use crate::app::{
    Action, App, Caret, CollectionView, DISCONNECT_SETTING, FAVORITES, InputField,
    LAN_HTTP_SETTING, PLAYLISTS, PlaybackMenu, PlaylistDialog, artists, bar_fraction, clean, name,
};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Cell, Clear, Gauge, List, ListItem, Paragraph, Row, Scrollbar,
        ScrollbarOrientation, ScrollbarState, Table, Wrap,
    },
};

use unicode_segmentation::UnicodeSegmentation;

const THEMES: [&str; 5] = ["Mint", "Amber", "Violet", "Ocean", "Mono"];
const LAYOUTS: [&str; 4] = ["Airwave", "Operations", "Tracker", "Btop"];
#[derive(Clone, Copy, Debug, PartialEq)]
struct Palette {
    bg: Color,
    fg: Color,
    dim: Color,
    accent: Color,
    secondary: Color,
    edge: Color,
    selected: Color,
    panel: Color,
}
fn palette(theme: usize) -> Palette {
    let values = match theme % 5 {
        0 => [
            (17, 24, 22),
            (215, 231, 221),
            (137, 163, 151),
            (166, 216, 145),
            (100, 207, 199),
            (57, 79, 67),
            (37, 61, 45),
            (22, 33, 28),
        ],
        1 => [
            (30, 24, 17),
            (239, 223, 196),
            (177, 151, 116),
            (237, 185, 97),
            (205, 153, 108),
            (89, 65, 39),
            (73, 51, 25),
            (39, 30, 20),
        ],
        2 => [
            (23, 21, 34),
            (228, 221, 245),
            (156, 144, 182),
            (195, 165, 246),
            (120, 190, 220),
            (67, 54, 91),
            (55, 40, 82),
            (30, 26, 45),
        ],
        3 => [
            (16, 23, 33),
            (211, 232, 243),
            (128, 158, 181),
            (99, 215, 223),
            (185, 156, 243),
            (43, 70, 94),
            (23, 57, 77),
            (20, 32, 46),
        ],
        _ => [
            (14, 14, 14),
            (224, 224, 224),
            (145, 145, 145),
            (245, 245, 245),
            (182, 182, 182),
            (65, 65, 65),
            (51, 51, 51),
            (23, 23, 23),
        ],
    };
    let [bg, fg, dim, accent, secondary, edge, selected, panel] =
        values.map(|(r, g, b)| Color::Rgb(r, g, b));
    Palette {
        bg,
        fg,
        dim,
        accent,
        secondary,
        edge,
        selected,
        panel,
    }
}
fn pane(title: String, p: Palette, active: bool) -> Block<'static> {
    Block::default()
        .title(format!(" {title} "))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if active { p.accent } else { p.edge }))
        .style(Style::default().fg(p.fg).bg(p.bg))
}
fn text(f: &mut Frame, r: Rect, s: impl Into<String>, color: Color) {
    f.render_widget(
        Paragraph::new(s.into()).style(Style::default().fg(color)),
        r,
    );
}
fn center(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}
fn inset(r: Rect, x: u16, y: u16) -> Rect {
    Rect::new(
        r.x + x.min(r.width),
        r.y + y.min(r.height),
        r.width.saturating_sub(x * 2),
        r.height.saturating_sub(y * 2),
    )
}
fn line(r: Rect, y: u16) -> Rect {
    Rect::new(r.x, r.y + y, r.width, if y < r.height { 1 } else { 0 })
}
fn label(a: &App, i: usize) -> &str {
    match i {
        0 => a.text("专辑", "Albums"),
        1 => a.text("歌手", "Artists"),
        2 => a.text("风格", "Genres"),
        3 => a.text("全部歌曲", "All songs"),
        FAVORITES => a.text("收藏", "Favorites"),
        _ => a.text("歌单", "Playlists"),
    }
}
fn button(f: &mut Frame, a: &mut App, r: Rect, label: &str, action: Action, p: Palette) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    text(f, r, label, p.accent);
    a.hits.push((r, action));
}
fn buttons(f: &mut Frame, a: &mut App, r: Rect, items: Vec<(String, Action)>, p: Palette) {
    let mut x = r.x;
    for (label, action) in items {
        let w = Line::from(label.as_str()).width() as u16;
        if x + w > r.right() {
            break;
        }
        button(
            f,
            a,
            Rect::new(x, r.y, w, r.height.min(1)),
            &label,
            action,
            p,
        );
        x += w + 2;
    }
}
fn toolbar(f: &mut Frame, a: &mut App, r: Rect, items: Vec<(String, &str, Action)>, p: Palette) {
    let width = items
        .iter()
        .map(|(label, _, _)| Line::from(label.as_str()).width())
        .sum::<usize>()
        + items.len().saturating_sub(1) * 2;
    let compact = width > usize::from(r.width);
    buttons(
        f,
        a,
        r,
        items
            .into_iter()
            .map(|(label, short, action)| (if compact { short.into() } else { label }, action))
            .collect(),
        p,
    );
}

fn ellipsize(value: &str, width: u16) -> String {
    let width = usize::from(width);
    if Line::from(value).width() <= width {
        return value.into();
    }
    let mut remaining = width.saturating_sub(1);
    let mut text = String::new();
    for grapheme in value.graphemes(true) {
        let size = Line::from(grapheme).width();
        if size > remaining {
            break;
        }
        text.push_str(grapheme);
        remaining -= size;
    }
    if width > 0 {
        text.push('…');
    }
    text
}

fn status(a: &App, p: Palette) -> (String, Color) {
    let error_color = Color::Rgb(235, 126, 119);
    if a.busy {
        let stage = match a.stage {
            "restore" => a.text("验证已保存的登录状态…", "Checking saved session…"),
            "discovery" => a.text("查询 FN ID…", "Resolving FN ID…"),
            "manual_probe" => a.text("检测 NAS 地址…", "Checking NAS address…"),
            "access_code" => a.text("验证飞牛访问码…", "Verifying Feiniu access code…"),
            "probing" => a.text("选择连接线路…", "Selecting connection route…"),
            "initialization" => a.text("检查音乐服务…", "Checking music service…"),
            "login" => a.text("登录并验证身份…", "Signing in…"),
            _ => a.text("加载曲库…", "Loading library…"),
        };
        return (
            format!(
                "{} {stage}",
                ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][a.tick % 10]
            ),
            p.dim,
        );
    }
    let (status, notice, seek_error) = a.footer_messages();
    if let Some(error) = status.filter(|_| a.error).or(seek_error) {
        (clean(error), error_color)
    } else if let Some(notice) = notice {
        (clean(notice), p.accent)
    } else {
        (clean(status.unwrap_or_default()), p.dim)
    }
}
pub fn draw(f: &mut Frame, a: &mut App) {
    let p = palette(a.config.theme);
    let area = f.area();
    a.hits.clear();
    a.track_list_rows = 0;
    a.seek_rect = None;
    f.render_widget(
        Block::default().style(Style::default().fg(p.fg).bg(p.bg)),
        area,
    );
    if area.width < 36 || area.height < 20 {
        a.playback_menu = None;
        f.render_widget(
            Paragraph::new(a.text(
                "终端过小，请调整到至少 36 × 20\nCtrl+C 退出",
                "Resize to at least 36 × 20\nCtrl+C to quit",
            ))
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(p.accent)),
            area,
        );
        return;
    }
    if a.history.offset.is_some() {
        playback_history(f, a, inset(area, 1, 0), p);
        return;
    }
    let body = inset(area, 1, 0);
    if let Some((directory, files)) = &a.online.local {
        let parts = Layout::vertical([Constraint::Length(3), Constraint::Min(1)]).split(body);
        let heading = format!(
            "{} · {}",
            a.text("本地目录", "Local directory"),
            clean(&directory.to_string_lossy())
        );
        let hint = if a.online.local_search.active {
            a.text(
                "Enter 定位 · ↑↓ 切换匹配 · Esc 取消",
                "Enter Locate · ↑↓ Next/Prev · Esc Cancel",
            )
        } else {
            a.text(
                "↑↓ 选择 · / 搜索 · n/N 下/上个 · Enter 打开/播放 · Esc 返回 · Q 退出",
                "↑↓ Select · / Search · n/N Next/Prev · Enter Open/Play · Esc Back · Q Quit",
            )
        };
        let (message, color) = if files.is_empty()
            && a.footer_messages().0.is_none()
            && a.footer_messages().1.is_none()
            && a.footer_messages().2.is_none()
        {
            (
                a.text(
                    "没有文件夹或支持的音频文件",
                    "No folders or supported audio files",
                )
                .into(),
                p.dim,
            )
        } else {
            status(a, p)
        };
        let history = a.text("[历史]", "[History]");
        let header = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(Line::from(history).width() as u16),
        ])
        .spacing(1)
        .split(line(parts[0], 0));
        text(f, header[0], heading, p.accent);
        button(f, a, header[1], history, Action::History, p);
        text(f, line(parts[0], 1), hint, p.dim);
        let search_line = line(parts[0], 2);
        if a.online.local_search.active {
            let badge = if a.online.local_search.query.trim().is_empty() {
                None
            } else if let Some(current) = a.online.local_search.current {
                Some((
                    format!("{}/{}", current + 1, a.online.local_search.matches.len()),
                    p.accent,
                ))
            } else {
                Some((
                    a.text("无匹配", "No match").to_owned(),
                    Color::Rgb(235, 126, 119),
                ))
            };
            let (input_area, badge_area) = if let Some((label, _)) = &badge {
                let cols = Layout::horizontal([
                    Constraint::Length(1),
                    Constraint::Min(1),
                    Constraint::Length(1),
                    Constraint::Length(Line::from(label.as_str()).width() as u16),
                ])
                .split(search_line);
                text(f, cols[0], "/", p.accent);
                (cols[1], Some(cols[3]))
            } else {
                let cols = Layout::horizontal([Constraint::Length(1), Constraint::Min(1)])
                    .split(search_line);
                text(f, cols[0], "/", p.accent);
                (cols[1], None)
            };
            input_line(
                f,
                input_area,
                &a.online.local_search.query,
                &mut a.online.local_search.caret,
                false,
                true,
                Style::default().fg(p.fg),
            );
            if let (Some((label, badge_color)), Some(area)) = (badge, badge_area) {
                text(f, area, label, badge_color);
            }
        } else if message.is_empty() && !a.online.local_search.query.trim().is_empty() {
            let query = clean(a.online.local_search.query.trim());
            let (summary, summary_color) = if let Some(current) = a.online.local_search.current {
                (
                    format!(
                        "/{query} · {}/{}",
                        current + 1,
                        a.online.local_search.matches.len()
                    ),
                    p.dim,
                )
            } else {
                (
                    format!("/{query} · {}", a.text("无匹配", "No match")),
                    Color::Rgb(235, 126, 119),
                )
            };
            text(f, search_line, summary, summary_color);
        } else {
            text(f, search_line, message, color);
        }
        library_layout(f, a, parts[1], p);
        playback_menu(f, a, parts[1], p);
        return;
    }
    if a.online.visible {
        let parts = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).split(body);
        mode_tabs(f, a, parts[0], p);
        online_page(f, a, parts[1], p);
        if a.settings.is_some() || a.help {
            a.hits.clear();
            a.seek_rect = None;
            if a.settings.is_some() {
                settings(f, a, area, p);
            } else {
                help_modal(f, a, area, p);
            }
        } else {
            playback_menu(f, a, parts[1], p);
        }
        return;
    }
    let parts = Layout::vertical([
        Constraint::Length(if a.connected { 4 } else { 2 }),
        Constraint::Min(1),
        Constraint::Length(2),
    ])
    .split(body);
    if a.connected {
        header(f, a, parts[0], p);
        mode_tabs(f, a, line(parts[0], 3), p);
    } else {
        login_header(f, a, parts[0], p);
        mode_tabs(f, a, line(parts[0], 1), p);
    }
    let (message, message_color) = status(a, p);
    if a.connected {
        library_layout(f, a, parts[1], p);
    } else if a.restoring {
        let panel = center(parts[1], 56, 9);
        f.render_widget(
            Paragraph::new(vec![
                Line::from(a.text("正在恢复登录状态", "Restoring your session")),
                Line::from(""),
                Line::from(a.text("验证成功后直接进入曲库", "Your library opens once verified")),
                Line::from(""),
                Line::from(message.clone()),
            ])
            .alignment(Alignment::Center)
            .style(Style::default().fg(p.accent)),
            panel,
        );
        if a.access_prompt.is_none() {
            let label = a.text("[Esc 切换地址]", "[Esc Switch address]");
            let button_area = center(line(panel, 6), Line::from(label).width() as u16, 1);
            button(f, a, button_area, label, Action::SwitchAddress, p);
        }
    } else {
        login(f, a, parts[1], p);
    }
    let footer = parts[2];
    text(f, line(footer, 0), message.as_str(), message_color);
    let help = if a.access_prompt.is_some() {
        a.text(
            "Enter 验证   Esc 切换地址",
            "Enter Verify   Esc Switch address",
        )
    } else if a.connected {
        if area.width >= 105 {
            a.text("↑↓ 选择  Tab 分类  ←→/hl 翻页  Enter 播放/打开  / 搜索  M 极简  O 模式  ? 帮助  Q 退出","↑↓ Select  Tab Library  ←→/hl Page  Enter Play/Open  / Search  M Minimal  O Mode  ? Help  Q Quit")
        } else if area.width >= 65 {
            a.text(
                "↑↓ 选择  Tab 分类  Enter 播放/打开  / 搜索  M 极简  ? 帮助",
                "↑↓ Select  Tab Library  Enter Play/Open  / Search  M Minimal  ? Help",
            )
        } else {
            a.text(
                "↑↓选择 Tab分类 ↵打开 /搜索 ?帮助",
                "↑↓ Select Tab Library ↵ Open / Find ? Help",
            )
        }
    } else if a.restoring {
        a.text(
            "Esc 切换地址   Ctrl+C 退出",
            "Esc Switch address   Ctrl+C Quit",
        )
    } else {
        a.text("Tab 切换焦点   Esc 退出", "Tab Focus   Esc Quit")
    };
    if !a.connected
        && a.access_prompt.is_none()
        && (a.player.is_some() || a.audio_loading.is_some())
    {
        let title = a
            .player
            .as_ref()
            .map(|player| player.title.as_str())
            .or(a.audio_loading.as_deref())
            .unwrap_or_default();
        if message.is_empty() {
            text(f, line(footer, 0), clean(title), p.fg);
        }
        playback_controls(f, a, line(footer, 1), p);
    } else {
        text(f, line(footer, 1), help, p.dim);
    }
    if a.editing || a.settings.is_some() || a.help {
        a.hits.clear();
        f.render_widget(Block::default().style(Style::default().bg(p.bg)), footer);
    }
    if a.editing {
        search(f, a, area, p);
    }
    if a.settings.is_some() {
        settings(f, a, area, p);
    }
    if a.help {
        help_modal(f, a, area, p);
    }
    if a.playlist_dialog.is_some() {
        a.hits.clear();
        playlist_dialog(f, a, area, p);
    }
    if a.access_prompt.is_some() {
        a.hits.clear();
        access_code_dialog(f, a, area, p);
    }
    playback_menu(f, a, parts[1], p);
}
fn playback_history(f: &mut Frame, a: &mut App, area: Rect, p: Palette) {
    use crate::app::history::Origin;

    let title = format!(
        "{} · {}",
        a.text("播放历史", "Playback history"),
        a.history.entries.len()
    );
    let back = a.text("[返回]", "[Back]");
    let header = Layout::horizontal([
        Constraint::Min(1),
        Constraint::Length(Line::from(back).width() as u16),
    ])
    .spacing(1)
    .split(line(area, 0));
    text(f, header[0], title, p.accent);
    button(f, a, header[1], back, Action::History, p);
    text(
        f,
        line(area, 1),
        a.text("↑↓ 滚动 · Esc 返回", "↑↓ Scroll · Esc Back"),
        p.dim,
    );
    let count = usize::from(area.height.saturating_sub(3));
    a.history.visible_rows = count;
    a.history.scroll(0);
    let offset = a.history.offset.unwrap_or_default();
    if a.history.entries.is_empty() {
        text(
            f,
            line(area, 3),
            a.text("还没有播放记录", "No playback history yet"),
            p.dim,
        );
    }
    let now = crate::app::history::now();
    for (row, entry) in a
        .history
        .entries
        .iter()
        .skip(offset)
        .take(count)
        .enumerate()
    {
        let origin = match entry.origin {
            Origin::Nas => "FN",
            Origin::Online => a.text("洛雪", "LX"),
            Origin::Local => a.text("本地", "Local"),
        };
        let minutes = now.saturating_sub(entry.played_at) / 60;
        let age = match minutes {
            0..=59 => format!("{minutes}{}", a.text(" 分钟前", "m ago")),
            60..=1439 => format!("{}{}", minutes / 60, a.text(" 小时前", "h ago")),
            _ => format!("{}{}", minutes / 1440, a.text(" 天前", "d ago")),
        };
        let row_area = line(area, 3 + row as u16);
        let columns = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(Line::from(age.as_str()).width() as u16),
        ])
        .spacing(1)
        .split(row_area);
        let mut label = format!("[{origin}] {}", clean(&entry.title));
        if !entry.artist.is_empty() && entry.artist != "—" {
            label.push_str(" · ");
            label.push_str(&clean(&entry.artist));
        }
        text(f, columns[0], label, p.fg);
        text(f, columns[1], age, p.dim);
    }
}

fn mode_tabs(f: &mut Frame, a: &mut App, area: Rect, p: Palette) {
    let nas = "FN";
    let online = a.text("洛雪", "LX");
    let label = |name, selected| {
        if selected {
            format!("▸ {name}")
        } else {
            format!("  {name}")
        }
    };
    let mut tabs = vec![
        (label(nas, !a.online.visible), Action::ShowOnline(false)),
        (label(online, a.online.visible), Action::ShowOnline(true)),
        (a.text("[历史]", "[History]").into(), Action::History),
    ];
    if a.online.visible {
        tabs.push((a.text("[P 设置]", "[P Settings]").into(), Action::Settings));
    }
    let switch = !a.online.visible;
    let hint = Rect::new(area.right().saturating_sub(4), area.y, 4, 1);
    buttons(
        f,
        a,
        Rect {
            width: area.width.saturating_sub(4),
            ..area
        },
        tabs,
        p,
    );
    button(f, a, hint, " F2 ", Action::ShowOnline(switch), p);
}

fn online_page(f: &mut Frame, a: &mut App, area: Rect, p: Palette) {
    use crate::app::OnlineInput;
    let rows = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(2),
    ])
    .split(area);
    let cloud = a.online.cloud_enabled();
    let mut top = vec![
        (
            a.text("[/ 搜索]", "[/ Search]").into(),
            "[/]",
            Action::OnlineSearch,
        ),
        (
            a.text("[V 发现]", "[V Discover]").into(),
            "[V]",
            Action::OnlineDiscovery,
        ),
    ];
    if !cloud {
        top.extend([
            (
                a.text("[I 导入]", "[I Import]").into(),
                "[I]",
                Action::OnlineImport,
            ),
            (
                a.text("[F 音源]", "[F Sources]").into(),
                "[F]",
                Action::OnlineSources,
            ),
        ]);
    }
    if crate::app::soda::Soda::available() && a.online.local.is_none() {
        top.push((
            a.text("[Z 汽水推荐]", "[Z Soda]").into(),
            "[Z]",
            Action::Soda,
        ));
    }
    top.push(if cloud {
        (
            a.text("[Y 云端已启用]", "[Y Cloud on]").into(),
            "[Y*]",
            Action::OnlineCloud,
        )
    } else {
        (
            a.text("[Y 云端]", "[Y Cloud]").into(),
            "[Y]",
            Action::OnlineCloud,
        )
    });
    toolbar(f, a, rows[0], top, p);

    let platform = a.online.platform.unwrap_or_else(|| {
        if area.width < 60 {
            a.text("全", "All")
        } else {
            a.text("全部平台", "All platforms")
        }
    });
    let soda = a.online.showing_soda();
    let navigation = if soda {
        (
            a.text("[Esc 返回]", "[Esc Back]").into(),
            "[Esc]",
            Action::SodaBack,
        )
    } else if a.online.discovery.is_some()
        && a.online.collections.is_none()
        && !a.online.sources_open
    {
        (
            a.text("[Esc 返回]", "[Esc Back]").into(),
            "[Esc]",
            Action::OnlineDiscoveryBack,
        )
    } else {
        (format!("[T {platform}]"), "[T]", Action::OnlinePlatform)
    };
    let mut actions = vec![
        ("[?]".into(), "[?]", Action::Help),
        navigation,
        (
            a.text("[B 歌单]", "[B Lists]").into(),
            "[B]",
            Action::OnlineCollections,
        ),
    ];
    if !soda {
        actions.push((
            a.text("[A 收藏]", "[A Save]").into(),
            "[A]",
            Action::OnlineFavorite,
        ));
    }
    toolbar(f, a, rows[1], actions, p);
    let mut status_row = rows[2];
    if !soda
        && a.online.download_progress().is_none()
        && !a.online.sources_open
        && a.online.collections.is_none()
        && a.online.discovery.as_ref().is_some_and(|d| d.has_more())
    {
        let label = a.text("[N 更多]", "[N More]");
        let width = Line::from(label).width() as u16;
        let cols = Layout::horizontal([Constraint::Min(0), Constraint::Length(width)])
            .spacing(1)
            .split(status_row);
        status_row = cols[0];
        button(f, a, cols[1], label, Action::OnlineMoreRecommendations, p);
    }
    let error = a.online_footer_error();
    let color = if error.is_some() || a.online.error_until.is_some() {
        Color::Rgb(235, 126, 119)
    } else {
        p.dim
    };
    let message = if let Some(error) = error {
        error
    } else if a.online.message.is_empty() {
        if a.online.cloud_enabled() {
            a.text("V 发现 · Y 云端设置", "V Discover · Y Cloud settings")
        } else {
            a.text("V 发现 · I 导入音源", "V Discover · I Import a source")
        }
    } else {
        &a.online.message
    };
    let source = if error.is_none() && a.online.error_until.is_none() && !a.online.sources_open {
        let name = if a.online.cloud_enabled() {
            a.online.cloud_name.as_deref()
        } else if a.player.is_some() && a.online.playing_source_name().is_some() {
            a.online.playing_source_name()
        } else {
            a.config
                .online_source
                .and_then(|index| a.config.online_sources.get(index))
                .map(|source| source.name.as_str())
        };
        name.filter(|name| *name != message)
            .map(|name| format!("{} · ", clean(name)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    if error.is_none()
        && a.online.error_until.is_none()
        && let Some(progress) = a.online.download_progress()
    {
        download_progress(f, a, status_row, p, progress);
    } else {
        text(f, status_row, format!("{source}{}", clean(message)), color);
    }
    let results = if !soda
        && a.online.discovery.is_some()
        && a.online.collections.is_none()
        && !a.online.sources_open
    {
        discovery_filters(f, a, rows[3], p)
    } else {
        rows[3]
    };
    library_layout(f, a, results, p);
    if let Some(row) = a.online.storage_row {
        online_storage(f, a, area, row, p);
    }
    if let Some(input) = a.online.input {
        let editing_filename = matches!(input, OnlineInput::StorageField(1));
        let input_row = if editing_filename { 2 } else { 0 };
        let panel = center(area, 66, 5 + input_row);
        f.render_widget(Clear, panel);
        let label = match input {
            OnlineInput::Proxy => a.text(
                "HTTP 代理 · IP 或域名 · 留空恢复默认",
                "HTTP proxy · IP or domain · Empty resets",
            ),
            OnlineInput::Cloud => a.text(
                "云端音源 HTTPS 地址 · 留空切回本地音源",
                "Cloud source HTTPS URL · Empty uses local sources",
            ),
            OnlineInput::Search => a.text("洛雪搜索", "LX Search"),
            OnlineInput::Import => a.text(
                "输入 .js 文件路径或 HTTPS 链接",
                "Enter a .js path or HTTPS URL",
            ),
            OnlineInput::Edit(_) => a.text(
                "更换脚本 · 路径或 HTTPS 链接",
                "Replace script · Path or HTTPS URL",
            ),
            OnlineInput::Rename(_) => a.text("编辑音源名称", "Edit source name"),
            OnlineInput::Delete(_) => a.text("删除音源？", "Delete source?"),
            OnlineInput::DeleteCollection(_) => a.text("删除歌单？", "Delete playlist?"),
            OnlineInput::RemoveCollectionTrack(_, _) => {
                a.text("从歌单移除歌曲？", "Remove track from playlist?")
            }
            OnlineInput::CollectionName => a.text("新建洛雪歌单", "New LX playlist"),
            OnlineInput::StorageField(0) => a.text(
                "下载目录 · 留空恢复默认",
                "Download folder · Empty uses default",
            ),
            OnlineInput::StorageField(_) => a.text("下载命名", "Download filename"),
        };
        f.render_widget(
            Block::bordered()
                .title(label)
                .style(Style::default().fg(p.accent).bg(p.bg)),
            panel,
        );
        let inner = inset(panel, 1, 1);
        if editing_filename {
            for (row, hint) in [
                a.text(
                    "{title} 歌名  {artist} 歌手",
                    "{title} Title  {artist} Artist",
                ),
                a.text(
                    "{album} 专辑  {platform} 平台",
                    "{album} Album  {platform} Site",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                text(f, line(inner, row as u16), hint, p.dim);
            }
        }
        if matches!(
            input,
            OnlineInput::Delete(_)
                | OnlineInput::DeleteCollection(_)
                | OnlineInput::RemoveCollectionTrack(_, _)
        ) {
            text(f, line(inner, input_row), clean(&a.online.text), p.fg);
        } else {
            input_line(
                f,
                line(inner, input_row),
                &a.online.text,
                &mut a.online.caret,
                false,
                true,
                Style::default().fg(p.fg),
            );
        }
        if matches!(input, OnlineInput::Proxy | OnlineInput::Cloud)
            && let Some(error) = &a.online.proxy_error
        {
            text(f, line(inner, 1), clean(error), Color::Rgb(235, 126, 119));
        }
        text(
            f,
            line(inner, input_row + 2),
            if input == OnlineInput::Proxy {
                a.text(
                    "Ctrl+C 复制 · 终端粘贴 · Enter 保存 · q 返回",
                    "Ctrl+C Copy · Paste · Enter Save · q Back",
                )
            } else {
                a.text("Enter 确认 · Esc 取消", "Enter Confirm · Esc Cancel")
            },
            p.dim,
        );
        a.hits.clear();
    }
}
fn download_progress(
    f: &mut Frame,
    a: &App,
    area: Rect,
    p: Palette,
    progress: crate::online::storage::DownloadProgress,
) {
    let label = a.text("正在下载", "Downloading");
    let size = if progress.written >= 1024 * 1024 {
        format!("{:.1} MiB", progress.written as f64 / (1024 * 1024) as f64)
    } else {
        format!("{:.1} KiB", progress.written as f64 / 1024.0)
    };
    let speed = format!("{:.1} KB/s", progress.kilobytes_per_second());
    let full = format!("{label} {speed} · {size}");
    let available = area.width.saturating_sub(9);
    let status = if Line::from(full.as_str()).width() <= usize::from(available) {
        full
    } else {
        format!("{label} {speed}")
    };
    let width = (Line::from(status.as_str()).width() as u16).min(available);
    let parts = Layout::horizontal([Constraint::Length(width), Constraint::Min(0)])
        .spacing(1)
        .split(area);
    text(f, parts[0], status, p.accent);
    if let Some(total) = progress.total.filter(|&size| size > 0) {
        let ratio = (progress.written as f64 / total as f64).clamp(0.0, 1.0);
        f.render_widget(
            Gauge::default()
                .ratio(ratio)
                .gauge_style(Style::default().fg(p.accent).bg(p.panel)),
            parts[1],
        );
    } else {
        let bar = parts[1];
        let marker_width = bar.width.min(3);
        let travel = (bar.width - marker_width) as usize;
        let offset = a.tick % (travel + 1);
        f.render_widget(Block::default().style(Style::default().bg(p.panel)), bar);
        f.render_widget(
            Block::default().style(Style::default().bg(p.accent)),
            Rect::new(bar.x + offset as u16, bar.y, marker_width, bar.height),
        );
    }
}

fn online_storage(f: &mut Frame, a: &mut App, area: Rect, selected: usize, p: Palette) {
    let panel = center(area, 84, 8);
    f.render_widget(Clear, panel);
    let block = pane(a.text("下载设置", "Download settings").into(), p, true);
    let inner = inset(block.inner(panel), 1, 0);
    f.render_widget(block, panel);
    a.hits.clear();
    a.seek_rect = None;
    let options = &a.config.online_storage;
    let labels = [
        a.text("下载目录", "Download folder"),
        a.text("下载命名", "Download filename"),
    ];
    let values = [
        options
            .download_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_default(),
        options.filename.clone(),
    ];
    for (index, (label, value)) in labels.into_iter().zip(values).enumerate() {
        let row = line(inner, index as u16 * 2);
        let color = if index == selected { p.accent } else { p.fg };
        text(
            f,
            row,
            format!("{} {label}", if index == selected { "▸" } else { " " }),
            color,
        );
        let value_row = line(inner, index as u16 * 2 + 1);
        text(f, value_row, format!("  {}", clean(&value)), p.dim);
        a.hits.push((row, Action::OnlineStorageRow(index)));
        a.hits.push((value_row, Action::OnlineStorageRow(index)));
    }
    text(
        f,
        line(inner, 5),
        a.text("Enter 更改 · Esc 返回", "Enter Change · Esc Back"),
        p.dim,
    );
}

fn discovery_filters(f: &mut Frame, a: &mut App, area: Rect, p: Palette) -> Rect {
    use crate::online::discovery::{FEEDS, Feed};

    let discovery = a.online.discovery.as_ref().unwrap();
    let mut x = area.x;
    let mut y = area.y;
    for (index, feed) in FEEDS.iter().enumerate() {
        let label = match feed {
            Feed::Kuwo => a.text("酷我短视频榜", "Kuwo Short Video"),
            Feed::NetEase => a.text("网易云飙升榜", "NetEase Rising"),
            _ => feed.label(a.config.english),
        };
        let active = discovery.feed == Some(index);
        let focused = discovery.choosing && discovery.cursor == index;
        let title = if active {
            format!("「{label}」")
        } else if focused {
            format!("▸ {label}  ")
        } else {
            format!("  {label}  ")
        };
        let width = Line::from(title.as_str()).width() as u16;
        if x + width > area.right() {
            x = area.x;
            y += 1;
        }
        if y >= area.bottom() {
            return Rect::new(area.x, area.bottom(), area.width, 0);
        }
        let rect = Rect::new(x, y, width, 1);
        text(
            f,
            rect,
            title,
            if active || focused { p.accent } else { p.fg },
        );
        a.hits.push((rect, Action::OnlineFeed(index)));
        x += width + 1;
    }
    let y = y + 1;
    let hint = if discovery.choosing {
        a.text("←→ 分类 · Enter 切换", "←→ Categories · Enter Switch")
    } else if discovery.showing_artists() {
        a.text("↑↓ 歌手 · Enter 查看歌曲", "↑↓ Artists · Enter View tracks")
    } else {
        a.text(
            "←→ 分类 · ↑↓ 曲目 · Esc 返回",
            "←→ Categories · ↑↓ Tracks · Esc Back",
        )
    };
    text(f, line(area, y - area.y), hint, p.dim);
    let y = (y + 1).min(area.bottom());
    Rect::new(area.x, y, area.width, area.bottom().saturating_sub(y))
}

fn soda_results(f: &mut Frame, a: &mut App, area: Rect, p: Palette, boxed: bool) {
    use crate::app::soda::CATEGORIES;

    let english = a.config.english;
    let title = a.text("汽水推荐 · 发现歌单", "Soda · Discover playlists");
    let (area, first_row) = if boxed {
        let block = pane(title.into(), p, true);
        let inner = block.inner(area);
        f.render_widget(block, area);
        (inner, 0)
    } else {
        text(f, line(area, 0), title, p.accent);
        (area, 1)
    };
    let category = a.online.soda.category;
    let mut x = area.x;
    let mut y = first_row;
    let compact = area.height < 10 || area.width < 45;
    if compact {
        let (_, zh, en) = CATEGORIES[category];
        let row = line(area, y);
        let cols = Layout::horizontal([
            Constraint::Length(4),
            Constraint::Min(1),
            Constraint::Length(4),
        ])
        .split(row);
        let previous = (category + CATEGORIES.len() - 1) % CATEGORIES.len();
        let next = (category + 1) % CATEGORIES.len();
        button(f, a, cols[0], "[‹]", Action::SodaCategory(previous), p);
        text(f, cols[1], if english { en } else { zh }, p.accent);
        button(f, a, cols[2], "[›]", Action::SodaCategory(next), p);
    } else {
        for (index, (_, zh, en)) in CATEGORIES.iter().enumerate() {
            let label = if english { en } else { zh };
            let label = if category == index {
                format!("[{label}]")
            } else {
                format!(" {label} ")
            };
            let width = Line::from(label.as_str()).width() as u16;
            if x + width > area.right() {
                x = area.x;
                y += 1;
            }
            if y >= area.height {
                return;
            }
            let rect = Rect::new(x, area.y + y, width, 1);
            text(
                f,
                rect,
                label,
                if category == index { p.accent } else { p.fg },
            );
            a.hits.push((rect, Action::SodaCategory(index)));
            x += width;
        }
    }
    y += 1;
    if y >= area.height {
        return;
    }
    let Some(view) = a.online.soda.views.get_mut(&category) else {
        return;
    };
    let playlist = view.opened.as_ref().and_then(|id| {
        view.playlists
            .as_ref()?
            .entries
            .iter()
            .find(|playlist| &playlist.id == id)
    });
    let category_loading = view.loading();
    let detail = view.opened.as_ref().and_then(|id| view.detail.get_mut(id));
    let detail_open = detail.is_some();
    let (heading, updated, loading, error) = if let Some(detail) = detail.as_deref() {
        (
            playlist
                .map(|playlist| playlist.title.as_str())
                .unwrap_or(""),
            detail.songs.as_ref().map(|cache| cache.updated),
            detail.loading(),
            detail.error.as_deref(),
        )
    } else {
        (
            if english {
                "Enter Open playlist"
            } else {
                "Enter 打开歌单"
            },
            view.playlists.as_ref().map(|cache| cache.updated),
            category_loading,
            view.error.as_deref(),
        )
    };
    let age = updated
        .and_then(|updated| updated.elapsed().ok())
        .map(|duration| {
            let minutes = duration.as_secs() / 60;
            if english {
                format!(" · Updated {minutes} min ago")
            } else {
                format!(" · {minutes} 分钟前更新")
            }
        })
        .unwrap_or_default();
    let status = match (loading, error.is_some(), updated.is_some(), english) {
        (true, _, _, true) => " · Loading…",
        (true, _, _, false) => " · 正在加载…",
        (_, true, true, true) => " · Refresh failed, showing cached results",
        (_, true, true, false) => " · 刷新失败，显示缓存",
        (_, true, false, true) => " · Load failed, press R to retry",
        (_, true, false, false) => " · 加载失败，按 R 重试",
        _ => "",
    };
    let heading = clean(heading);
    let status_line = if let Some(error) = error.filter(|_| !loading) {
        if compact {
            format!("{} · {}", clean(error), heading)
        } else {
            format!("{heading}{status} · {}{age}", clean(error))
        }
    } else {
        format!("{heading}{status}{age}")
    };
    text(f, line(area, y), status_line, p.dim);
    y += 1;
    let count = usize::from(area.height.saturating_sub(y));
    if detail_open {
        a.track_list_rows = count;
    }
    let (offset, selected, rows) = if let Some(detail) = detail {
        let rows = detail
            .songs
            .iter()
            .flat_map(|cache| &cache.entries)
            .enumerate()
            .map(|(index, song)| {
                let unmatched = if english {
                    " [Unmatched]"
                } else {
                    " [未匹配]"
                };
                let marker = if detail.matches.get(&index).is_some_and(Vec::is_empty) {
                    unmatched
                } else {
                    ""
                };
                format!(
                    "{} · {}{marker}",
                    clean(&song.title),
                    clean(&song.artists.join(" / "))
                )
            })
            .collect::<Vec<_>>();
        (&mut detail.offset, detail.selected, rows)
    } else {
        let rows = view
            .playlists
            .iter()
            .flat_map(|cache| &cache.entries)
            .map(|playlist| clean(&playlist.title))
            .collect::<Vec<_>>();
        (&mut view.offset, view.selected, rows)
    };
    *offset = result_offset(*offset, selected, count, rows.len());
    for (index, label) in rows.into_iter().enumerate().skip(*offset).take(count) {
        let rect = line(area, y + (index - *offset) as u16);
        let active = index == selected;
        let cursor = if active { "▸" } else { " " };
        text(
            f,
            rect,
            format!("{cursor} {label}"),
            if active { p.accent } else { p.fg },
        );
        a.hits.push((rect, Action::SodaRow(index)));
    }
}

fn online_results(f: &mut Frame, a: &mut App, area: Rect, p: Palette, boxed: bool) {
    use crate::online::PLATFORMS;

    use crate::online::discovery::FEEDS;

    let heading = a.online.discovery.as_ref().and_then(|d| {
        if let Some((index, _)) = d.artist_open {
            return d.artists.get(index).map(|artist| artist.name.as_str());
        }
        if !matches!(
            d.feed.map(|index| FEEDS[index]),
            Some(crate::online::discovery::Feed::Daily)
        ) {
            return None;
        }
        d.resolved.map(|feed| feed.label(a.config.english))
    });
    let flat =
        a.online.discovery.is_some() && a.online.collections.is_none() && !a.online.sources_open;
    let ranked = a.online.collections.is_none()
        && a.online
            .discovery
            .as_ref()
            .and_then(|d| d.resolved)
            .is_some_and(|feed| feed.is_chart());
    let results = if boxed && !flat {
        let title = if a.online.local.is_some() {
            a.text("本地歌曲", "Local tracks")
        } else if a.online.sources_open {
            a.text("音源", "Sources")
        } else if a.online.collections.is_some() {
            a.text("歌单", "Playlists")
        } else {
            a.text("搜索结果", "Search results")
        };
        let block = pane(title.into(), p, false);
        let inner = block.inner(area);
        f.render_widget(block, area);
        inner
    } else {
        area
    };
    if flat
        && let Some(discovery) = &a.online.discovery
        && discovery.showing_artists()
    {
        let count = usize::from(results.height);
        let start = result_offset(
            a.online.result_offset,
            a.online.selected,
            count,
            discovery.artists.len(),
        );
        a.online.result_offset = start;
        for (index, artist) in discovery.artists.iter().enumerate().skip(start).take(count) {
            let row = line(results, (index - start) as u16);
            let selected = index == a.online.selected;
            let cursor = if selected { "▸" } else { " " };
            text(
                f,
                row,
                format!("{cursor} {:>3}  {}", index + 1, clean(&artist.name)),
                if selected { p.accent } else { p.fg },
            );
            a.hits.push((row, Action::OnlineArtist(index)));
        }
        return;
    }
    if a.online.sources_open {
        let enable = a.text("[启用]", "[Enable]");
        let disable = a.text("[X 停用]", "[X Disable]");
        let rename = a.text("[C 改名]", "[C Rename]");
        let edit = a.text("[U 换脚本]", "[U Edit]");
        let delete = a.text(
            "[D 删除]",
            if results.width < 36 {
                "[D]"
            } else {
                "[D Delete]"
            },
        );
        buttons(
            f,
            a,
            line(results, 0),
            vec![
                (enable.into(), Action::OnlineEnable),
                (disable.into(), Action::OnlineDisable),
                (delete.into(), Action::OnlineDelete),
            ],
            p,
        );
        buttons(
            f,
            a,
            line(results, 1),
            vec![
                (rename.into(), Action::OnlineRename),
                (edit.into(), Action::OnlineEdit),
            ],
            p,
        );
        let quality = crate::online::QUALITIES[a.config.quality_index()];
        let compact_quality = format!("[L {quality}]");
        toolbar(
            f,
            a,
            line(results, 2),
            vec![
                (
                    a.text("[H 检测]", "[H Test]").into(),
                    "[H]",
                    Action::OnlineProbe,
                ),
                (
                    format!("[L {} {quality}]", a.text("音质", "Quality")),
                    &compact_quality,
                    Action::OnlineQuality,
                ),
                (
                    a.text("[W 备用]", "[W Backup]").into(),
                    "[W]",
                    Action::OnlineBackup,
                ),
            ],
            p,
        );
        let count = results.height.saturating_sub(3) as usize;
        let start = a
            .online
            .source_selected
            .saturating_sub(count.saturating_sub(1));
        for (offset, source) in a
            .config
            .online_sources
            .iter()
            .enumerate()
            .skip(start)
            .take(count)
        {
            let row = line(results, (offset - start + 3) as u16);
            let backup = if a.config.online_backup.as_deref() == Some(source.origin.as_str()) {
                a.text("[备用] ", "[Backup] ")
            } else {
                ""
            };
            let active = if a.config.online_source == Some(offset) {
                "●"
            } else {
                "○"
            };
            let cursor = if a.online.source_selected == offset {
                "▸"
            } else {
                " "
            };
            let label = format!(
                "{cursor}{active} {backup}{} {} {} · {}",
                clean(&source.name),
                clean(&source.version),
                clean(&source.author),
                clean(&source.origin)
            );
            text(
                f,
                row,
                label,
                if a.online.source_selected == offset {
                    p.accent
                } else {
                    p.fg
                },
            );
            a.hits.push((row, Action::OnlineSource(offset)));
        }
    } else if matches!(
        a.online.collections,
        Some(CollectionView::Pick | CollectionView::List)
    ) {
        let mut items = vec![(
            a.text("[N 新建歌单]", "[N New playlist]").into(),
            Action::OnlineCreateCollection,
        )];
        if matches!(a.online.collections, Some(CollectionView::List)) {
            items.push((
                a.text("[D 删除歌单]", "[D Delete playlist]").into(),
                Action::OnlineDeleteCollectionEntry,
            ));
        }
        buttons(f, a, line(results, 0), items, p);
        let count = results.height.saturating_sub(1) as usize;
        let start = a
            .online
            .collection_selected
            .saturating_sub(count.saturating_sub(1));
        if matches!(a.online.collections, Some(CollectionView::Pick))
            && a.config.online_collections.is_empty()
        {
            text(
                f,
                line(results, 1),
                a.text("新建歌单以收藏歌曲", "Create a playlist to save this track"),
                p.dim,
            );
        }
        for (index, collection) in a
            .config
            .online_collections
            .iter()
            .enumerate()
            .skip(start)
            .take(count)
        {
            let row = line(results, (index - start + 1) as u16);
            let selected = index == a.online.collection_selected;
            text(
                f,
                row,
                format!(
                    "{} {}  ({})",
                    if selected { "▸" } else { " " },
                    clean(&collection.name),
                    collection.tracks.len()
                ),
                if selected { p.accent } else { p.fg },
            );
            a.hits.push((row, Action::OnlineCollection(index)));
        }
    } else {
        let mut results = results;
        if flat && let Some(heading) = heading {
            text(f, line(results, 0), clean(heading), p.accent);
            results =
                Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(results)[1];
        }
        if let Some(CollectionView::Tracks(index)) = a.online.collections
            && let Some(collection) = a.config.online_collections.get(index)
        {
            let name = clean(&collection.name);
            let label = a.text("[D 移除歌曲]", "[D Remove track]");
            let row = line(results, 0);
            let button_width = Line::from(label).width() as u16;
            if row.width >= button_width + 2 {
                let name_width =
                    (Line::from(name.as_str()).width() as u16).min(row.width - button_width - 2);
                text(
                    f,
                    Rect::new(row.x, row.y, name_width, row.height),
                    name,
                    p.accent,
                );
                button(
                    f,
                    a,
                    Rect::new(row.x + name_width + 2, row.y, button_width, row.height),
                    label,
                    Action::OnlineDeleteCollectionEntry,
                    p,
                );
            } else {
                text(f, row, name, p.accent);
            }
            results =
                Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(results)[1];
        }
        let compact = !flat && a.online.local.is_none() && results.width < 64;
        let row_height = if compact { 2 } else { 1 };
        let count = (results.height / row_height) as usize;
        a.track_list_rows = count;
        let start = result_offset(
            a.online.result_offset,
            a.online.selected,
            count,
            a.online_result_tracks().len(),
        );
        a.online.result_offset = start;
        let mut hits = Vec::new();
        for (index, track) in a
            .online_result_tracks()
            .iter()
            .enumerate()
            .skip(start)
            .take(count)
        {
            let row = line(results, (index - start) as u16 * row_height);
            let selected = a.online.selected == index;
            let platform = PLATFORMS
                .iter()
                .find(|(key, _)| *key == track.platform)
                .map_or(track.platform.as_str(), |(_, label)| {
                    label
                        .split(" / ")
                        .nth(usize::from(a.config.english))
                        .unwrap_or(label)
                });
            let cursor = if selected { "▸" } else { " " };
            let rank = if ranked {
                format!("{} ", index + 1)
            } else {
                String::new()
            };
            let title = if a.online.local.is_some() {
                format!("{cursor} {}", clean(&track.title))
            } else {
                format!(
                    "{cursor} {rank}[{platform}] {}  ·  {}",
                    clean(&track.title),
                    clean(&track.artist)
                )
            };
            let qualities = a.online.track_qualities(&track.platform).join(" / ");
            let color = if selected { p.accent } else { p.fg };
            if compact {
                let quality_row = line(results, row.y - results.y + 1);
                text(f, row, title, color);
                text(f, quality_row, format!("  {qualities}"), p.dim);
                hits.push((quality_row, Action::OnlineTrack(index)));
            } else if qualities.is_empty() {
                text(f, row, title, color);
            } else {
                let columns = Layout::horizontal([
                    Constraint::Min(1),
                    Constraint::Length(qualities.len() as u16 + 2),
                ])
                .split(row);
                text(f, columns[0], title, color);
                text(f, columns[1], format!("  {qualities}"), p.dim);
            }
            hits.push((row, Action::OnlineTrack(index)));
        }
        a.hits.extend(hits);
    }
}

fn result_offset(offset: usize, selected: usize, visible: usize, len: usize) -> usize {
    offset
        .clamp(selected.saturating_sub(visible.saturating_sub(1)), selected)
        .min(len.saturating_sub(visible))
}

fn route_label(a: &App, route: &termune::Candidate) -> String {
    if route.relay {
        return a.text("FN Connect 中继", "FN Connect relay").into();
    }
    if route.label == termune::connection::MANUAL_ROUTE {
        let kind = a.text("手动地址", "Manual");
        return format!("{kind} · {}", route.base.as_str().trim_end_matches('/'));
    }
    let kind = match route.label {
        "局域网 IPv4" | "局域网 IPv6" => a.text("局域网", "LAN"),
        "公网 IPv4" | "公网 IPv6" => a.text("公网直连", "Public IP"),
        "DDNS HTTPS" => "DDNS",
        _ => a.text("直连", "Direct"),
    };
    match route.base.host_str() {
        Some(host) => format!("{kind} · {host}"),
        None => kind.into(),
    }
}
fn header(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let cols = Layout::horizontal([
        Constraint::Min(10),
        Constraint::Length(12),
        Constraint::Length(4),
    ])
    .split(line(r, 0));
    text(f, cols[0], "◉ termune", p.accent);
    button(
        f,
        a,
        cols[1],
        a.text("[P 设置]", "[P Settings]"),
        Action::Settings,
        p,
    );
    text(
        f,
        cols[2],
        if a.connected {
            "●"
        } else if a.busy {
            "◌"
        } else {
            "○"
        },
        if a.connected { p.secondary } else { p.dim },
    );
    if a.connected {
        let meta = if r.width >= 85 {
            format!(
                "{} · {}   /   {} · {}",
                a.server,
                a.username,
                if a.config.professional {
                    LAYOUTS[a.config.layout % 4]
                } else {
                    a.text("极简", "Minimal")
                },
                THEMES[a.config.theme % 5]
            )
        } else {
            format!("{} · {}", a.server, a.username)
        };
        if let Some(route) = &a.route {
            let label = route_label(a, route);
            let combined = format!("{meta}   /   {label}");
            if Line::from(combined.as_str()).width() <= r.width as usize {
                text(f, line(r, 1), combined, p.dim);
                return;
            }
            text(f, line(r, 2), label, p.dim);
        }
        text(f, line(r, 1), meta, p.dim);
    }
}
fn login_header(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let help = a.text("[F1 帮助]", "[F1 Help]");
    let settings = a.text("[设置]", "[Settings]");
    let controls = Line::from(help).width() + Line::from(settings).width() + 2;
    let cols = Layout::horizontal([Constraint::Min(10), Constraint::Length(controls as u16)])
        .split(line(r, 0));
    let mut brand = Line::from(vec![
        Span::styled(">_  ", Style::default().fg(p.accent)),
        Span::styled(
            "TERMUNE",
            Style::default().fg(p.fg).add_modifier(Modifier::BOLD),
        ),
    ]);
    if r.width >= 55 {
        brand.spans.push(Span::styled(
            a.text("   飞牛音乐终端", "   Feiniu Music Terminal"),
            Style::default().fg(p.dim),
        ));
    }
    f.render_widget(Paragraph::new(brand), cols[0]);
    if !a.busy && !a.restoring && a.access_prompt.is_none() {
        buttons(
            f,
            a,
            cols[1],
            vec![
                (settings.into(), Action::Settings),
                (help.into(), Action::Help),
            ],
            p,
        );
    }
}

fn access_code_dialog(frame: &mut Frame, app: &mut App, area: Rect, p: Palette) {
    let prompt = app.access_prompt.as_ref().unwrap();
    let origin_root_available = prompt.origin_root_available;
    let has_lan = prompt.lan_address.is_some();
    let address_rows = u16::from(has_lan);
    let verify = if has_lan {
        app.text("[Enter 验证局域网]", "[Enter Verify LAN]")
    } else {
        app.text("[Enter 验证]", "[Enter Verify]")
    };
    let switch = app.text("[Esc 切换地址]", "[Esc Switch address]");
    let verify_width = Line::from(verify).width() as u16;
    let switch_width = Line::from(switch).width() as u16;
    let switch_offset = verify_width + 3;
    let stacked = switch_offset + switch_width > area.width.min(54).saturating_sub(4);
    let modal = center(
        area,
        54,
        7 + u16::from(stacked) + 2 * u16::from(origin_root_available) + 2 * address_rows,
    );
    frame.render_widget(Clear, modal);
    let block = pane(app.text("飞牛访问码", "Feiniu access code").into(), p, true);
    let inner = inset(block.inner(modal), 1, 0);
    frame.render_widget(block, modal);
    if let Some(address) = &prompt.lan_address {
        let label = app.text("局域网", "LAN");
        frame.render_widget(
            Paragraph::new(format!("{label} · {}", clean(address)))
                .wrap(Wrap { trim: false })
                .style(Style::default().fg(p.dim)),
            Rect::new(inner.x, inner.y + 1, inner.width, 2),
        );
    } else {
        text(
            frame,
            line(inner, 1),
            app.text("验证访问码后继续登录", "Verify the access code to continue"),
            p.dim,
        );
    }
    let prompt = app.access_prompt.as_mut().unwrap();
    let hits = input_line(
        frame,
        line(inner, 2 + address_rows),
        &prompt.input,
        &mut prompt.caret,
        true,
        !app.busy,
        Style::default().fg(p.fg).bg(p.selected),
    );
    let actions = line(inner, 4 + address_rows);
    let verify_area = Rect {
        width: verify_width,
        ..actions
    };
    if app.busy {
        text(frame, verify_area, app.text("验证中…", "Verifying…"), p.dim);
    } else {
        app.hits.extend(
            hits.into_iter()
                .map(|(rect, offset)| (rect, Action::InputCaret(InputField::AccessCode, offset))),
        );
        button(frame, app, verify_area, verify, Action::SubmitAccessCode, p);
    }
    let (x, y) = if stacked {
        (inner.x, actions.y + 1)
    } else {
        (actions.x + switch_offset, actions.y)
    };
    let switch_area = Rect::new(x, y, switch_width, 1);
    button(frame, app, switch_area, switch, Action::SwitchAddress, p);
    let extra_row = 5 + u16::from(stacked) + address_rows;
    if origin_root_available {
        let root_row = extra_row;
        text(
            frame,
            line(inner, root_row),
            app.text(
                "同域名 /access_code_verify",
                "Same host /access_code_verify",
            ),
            p.dim,
        );
        if !app.busy {
            let label = app.text("[F3 根路径验证]", "[F3 Verify at root]");
            buttons(
                frame,
                app,
                line(inner, root_row + 1),
                vec![(label.into(), Action::SubmitRootAccessCode)],
                p,
            );
        }
    }
    if has_lan && !app.busy {
        let label = app.text("[F4 使用中继]", "[F4 Use relay]");
        buttons(
            frame,
            app,
            line(inner, extra_row),
            vec![(label.into(), Action::SubmitRelayAccessCode)],
            p,
        );
    }
}

fn input_line(
    frame: &mut Frame,
    area: Rect,
    value: &str,
    caret: &mut Caret,
    masked: bool,
    focused: bool,
    style: Style,
) -> Vec<(Rect, usize)> {
    if area.is_empty() {
        return Vec::new();
    }
    let graphemes: Vec<_> = value
        .grapheme_indices(true)
        .map(|(index, grapheme)| {
            let display = if masked {
                "•".into()
            } else {
                clean(grapheme)
            };
            let width = Line::from(display.as_str()).width() as u16;
            (index, display, width)
        })
        .collect();
    let cursor = graphemes.partition_point(|(index, _, _)| *index < caret.position(value));
    let mut start = graphemes
        .partition_point(|(index, _, _)| *index < caret.viewport)
        .min(cursor);
    let mut caret_column: usize = graphemes[start..cursor]
        .iter()
        .map(|(_, _, width)| usize::from(*width))
        .sum();
    // Reserve a cell for the caret when it sits at the end of a full line.
    while caret_column >= usize::from(area.width) {
        caret_column -= usize::from(graphemes[start].2);
        start += 1;
    }
    caret.viewport = graphemes
        .get(start)
        .map_or(value.len(), |(index, _, _)| *index);
    let mut hits = Vec::new();
    let mut visible = String::new();
    let mut x = area.x;
    let mut end = value.len();
    for (index, display, width) in &graphemes[start..] {
        if *width > area.right() - x {
            end = *index;
            break;
        }
        if *width > 0 {
            hits.push((Rect::new(x, area.y, *width, 1), *index));
            visible.push_str(display);
            x += width;
        }
    }
    if x < area.right() {
        hits.push((Rect::new(x, area.y, area.right() - x, 1), end));
    }
    frame.render_widget(Paragraph::new(visible).style(style), area);
    if focused {
        frame.set_cursor_position((area.x + caret_column as u16, area.y));
    }
    hits
}

fn login(frame: &mut Frame, app: &mut App, area: Rect, p: Palette) {
    use termune::connection::{Target, has_login_suffix};
    let spacious = area.height >= 21;
    let gap = u16::from(spacious);
    let form = center(area, 56, if spacious { 21 } else { 16 });
    let card = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(p.edge))
        .style(Style::default().fg(p.fg).bg(p.panel));
    let inner = inset(card.inner(form), if form.width >= 46 { 3 } else { 1 }, 0);
    frame.render_widget(card, form);
    let rows = Layout::vertical([
        Constraint::Length(gap),
        Constraint::Length(2),
        Constraint::Length(gap),
        Constraint::Length(8 + gap * 2),
        Constraint::Length(gap),
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(inner);
    frame.render_widget(
        Paragraph::new(app.text("登录飞牛音乐", "Sign in to Feiniu Music"))
            .style(Style::default().fg(p.fg).add_modifier(Modifier::BOLD)),
        line(rows[1], 0),
    );
    text(
        frame,
        line(rows[1], 1),
        app.text(
            "使用音乐独立账号连接曲库",
            "Sign in with your Music account",
        ),
        p.dim,
    );
    let labels = [
        app.text("FN ID 或 NAS 地址", "FN ID or NAS address"),
        app.text("用户名", "Username"),
        app.text("密码", "Password"),
    ];
    for (i, label) in labels.into_iter().enumerate() {
        let row = i as u16 * (2 + gap) + u16::from(i > 0) * 2;
        let label_area = line(rows[3], row);
        let field = line(rows[3], row + 1);
        let active = app.focus == i && !app.busy;
        text(
            frame,
            label_area,
            label,
            if active { p.accent } else { p.fg },
        );
        let field_style = Style::default().bg(if active { p.selected } else { p.bg });
        frame.render_widget(Block::default().style(field_style), field);
        let value = &app.fields[i];
        let hits = input_line(
            frame,
            Rect::new(
                field.x + 1,
                field.y,
                field.width.saturating_sub(2),
                field.height,
            ),
            value,
            &mut app.login_carets[i],
            i == 2,
            active && app.settings.is_none() && !app.help,
            field_style,
        );
        if !app.busy {
            app.hits.push((
                Rect::new(field.x, label_area.y, field.width, 2),
                Action::Field(i),
            ));
            app.hits
                .extend(hits.into_iter().map(|(rect, offset)| {
                    (rect, Action::InputCaret(InputField::Login(i), offset))
                }));
        }
    }
    let allow_http = app.allow_lan_http();
    let target = Target::parse(&app.fields[0]).ok();
    let manual_http = target.as_ref().is_some_and(Target::requires_lan_http);
    let http_blocked = !allow_http && manual_http;
    let target_hint = if http_blocked {
        app.text(
            "局域网 HTTP 已关闭，请开启或使用 HTTPS",
            "LAN HTTP is off. Enable it or use HTTPS.",
        )
    } else {
        match &target {
            Some(Target::FnId(_)) => app.text(
                "FN ID · 自动探测连接线路",
                "FN ID · Automatic route discovery",
            ),
            Some(Target::Manual { .. }) if manual_http => {
                app.text("局域网 HTTP 直连", "Direct connection over LAN HTTP")
            }
            Some(Target::Manual { .. }) => app.text(
                "HTTPS 直连 · NAS 基础地址",
                "HTTPS direct · NAS base address",
            ),
            None => app.text(
                "例如 FN ID 或 https://nas.example.com",
                "Example: FN ID or https://nas.example.com",
            ),
        }
    };
    text(
        frame,
        line(rows[3], 2),
        target_hint,
        if http_blocked { Color::Yellow } else { p.dim },
    );
    if http_blocked && !app.busy {
        let label = app.text("[F5 打开设置]", "[F5 Open settings]");
        let area = line(rows[3], 3);
        button(
            frame,
            app,
            Rect {
                width: area.width.min(Line::from(label).width() as u16),
                ..area
            },
            label,
            Action::LanHttpSettings,
            p,
        );
    } else if matches!(&target, Some(Target::Manual { base, .. }) if has_login_suffix(base)) {
        text(
            frame,
            line(rows[3], 3),
            app.text(
                "网页登录地址请去掉 /login",
                "For a web login page, remove the trailing /login",
            ),
            p.dim,
        );
    }
    let checkbox_label = app.text("下次自动登录", "Sign in automatically");
    let checkbox = format!(
        "[{}] {checkbox_label}",
        if app.remember { "x" } else { " " }
    );
    let checkbox_area = line(rows[5], 0);
    let width = (Line::from(checkbox.as_str()).width() as u16).min(checkbox_area.width);
    let checkbox_area = Rect {
        width,
        ..checkbox_area
    };
    frame.render_widget(
        Paragraph::new(checkbox).style(if app.focus == 3 && !app.busy {
            Style::default().fg(p.accent).bg(p.selected)
        } else {
            Style::default().fg(p.fg)
        }),
        checkbox_area,
    );
    if !app.busy {
        app.hits.push((checkbox_area, Action::ToggleRemember));
    }
    let warn_http = allow_http && (manual_http || matches!(target, Some(Target::FnId(_))));
    let hint = if warn_http && manual_http {
        app.text(
            "此地址使用 HTTP，凭据未加密",
            "This HTTP address sends credentials unencrypted",
        )
    } else if warn_http {
        app.text(
            "已允许未加密的局域网 HTTP 线路",
            "Unencrypted LAN HTTP routes are allowed",
        )
    } else {
        app.text("仅在系统凭据库保存 Token", "Token stored in system vault")
    };
    text(
        frame,
        line(rows[5], 1),
        format!("    {hint}"),
        if warn_http { Color::Yellow } else { p.dim },
    );

    let button = Rect {
        width: 14,
        ..rows[7]
    };
    let (label, style) = if app.busy {
        (
            app.text("正在连接…", "Connecting…"),
            Style::default().fg(p.dim).bg(p.selected),
        )
    } else {
        let style = if http_blocked {
            Style::default().fg(p.dim).bg(p.selected)
        } else if app.focus == 4 {
            Style::default().fg(p.bg).bg(p.accent)
        } else {
            Style::default().fg(p.accent).bg(p.selected)
        };
        (
            app.text("登录", "Sign in"),
            style.add_modifier(Modifier::BOLD),
        )
    };
    frame.render_widget(
        Paragraph::new(label)
            .alignment(Alignment::Center)
            .style(style),
        button,
    );
    if !app.busy && !http_blocked {
        app.hits.push((button, Action::Connect));
        let hint = Rect {
            x: button.right() + 2,
            width: rows[7].width.saturating_sub(button.width + 2),
            ..button
        };
        text(frame, hint, "Enter", p.dim);
    }
}

#[derive(PartialEq, Eq)]
enum PlayerLyrics {
    Hidden,
    Below,
    Beside,
}

fn library_layout(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let list = |f: &mut Frame, a: &mut App, r, boxed, detailed| {
        if a.online.visible && a.online.showing_soda() {
            soda_results(f, a, r, p, boxed);
        } else if a.online.visible {
            online_results(f, a, r, p, boxed);
        } else {
            library(f, a, r, p, boxed, detailed);
        }
    };
    let layout = a.config.layout % 4;
    let min_height = match (a.online.visible, layout) {
        (false, 1 | 3) => 21,
        (false, 2) => 19,
        _ => 18,
    };
    if a.config.professional && (r.width < 72 || r.height < min_height) {
        if a.online.visible {
            let (results, player) = if layout == 1 {
                let slots = Layout::vertical([Constraint::Min(4), Constraint::Length(8)]).split(r);
                (slots[0], slots[1])
            } else {
                let slots = Layout::vertical([Constraint::Length(8), Constraint::Min(4)]).split(r);
                (slots[1], slots[0])
            };
            let lyrics = if r.width >= 65 && layout != 1 {
                PlayerLyrics::Beside
            } else {
                PlayerLyrics::Hidden
            };
            player_panel(
                f,
                a,
                player,
                p,
                layout == 1 || layout == 3,
                lyrics,
                Some(LAYOUTS[layout]),
            );
            list(f, a, results, false, false);
            return;
        }
        let (height, lyrics) = if r.width >= 65 && r.height >= 16 {
            (8, PlayerLyrics::Beside)
        } else {
            (6, PlayerLyrics::Hidden)
        };
        let rows = Layout::vertical([Constraint::Length(height), Constraint::Min(3)])
            .spacing(u16::from(r.height >= height + 9))
            .split(r);
        player_panel(f, a, rows[0], p, false, lyrics, None);
        list(f, a, rows[1], false, false);
        return;
    }
    if !a.config.professional {
        let rows = Layout::vertical([Constraint::Min(5), Constraint::Length(6)])
            .spacing(1)
            .split(r);
        list(f, a, rows[0], false, false);
        player_panel(f, a, rows[1], p, false, PlayerLyrics::Hidden, None);
        return;
    }
    match layout {
        0 => {
            let cols = Layout::horizontal([Constraint::Min(28), Constraint::Percentage(60)])
                .spacing(2)
                .split(inset(r, 1, 1));
            player_panel(
                f,
                a,
                cols[0],
                p,
                false,
                PlayerLyrics::Below,
                Some("AIRWAVE"),
            );
            list(f, a, cols[1], false, false);
        }
        1 => {
            let rows = Layout::vertical([Constraint::Min(5), Constraint::Length(10)])
                .spacing(1)
                .split(r);
            let cols = Layout::horizontal([Constraint::Percentage(65), Constraint::Percentage(35)])
                .spacing(1)
                .split(rows[0]);
            list(f, a, cols[0], true, true);
            media_sidebar(f, a, cols[1], p);
            player_panel(
                f,
                a,
                rows[1],
                p,
                true,
                PlayerLyrics::Hidden,
                Some("OPERATIONS"),
            );
        }
        2 => {
            let rows = Layout::vertical([Constraint::Length(10), Constraint::Min(5)])
                .spacing(1)
                .split(r);
            player_panel(
                f,
                a,
                rows[0],
                p,
                false,
                PlayerLyrics::Beside,
                Some("TRACKER"),
            );
            list(f, a, rows[1], false, true);
        }
        _ => {
            let rows = Layout::vertical([Constraint::Length(11), Constraint::Min(5)])
                .spacing(1)
                .split(r);
            player_panel(f, a, rows[0], p, true, PlayerLyrics::Beside, Some("BTOP"));
            let cols = Layout::horizontal([Constraint::Percentage(68), Constraint::Percentage(32)])
                .spacing(1)
                .split(rows[1]);
            list(f, a, cols[0], true, true);
            inspector(f, a, cols[1], p, true);
        }
    }
}
fn selected(a: &App) -> Option<&serde_json::Value> {
    a.view()
        .table
        .selected()
        .and_then(|i| a.view().items.get(i))
}
fn player_panel(
    f: &mut Frame,
    a: &mut App,
    r: Rect,
    p: Palette,
    boxed: bool,
    player_lyrics: PlayerLyrics,
    layout: Option<&str>,
) {
    let title = layout.unwrap_or(a.text("播放", "Player"));
    let block = if boxed {
        pane(title.into(), p, false).border_style(Style::default().fg(p.secondary))
    } else {
        Block::default()
            .title(title.to_owned())
            .title_style(Style::default().fg(p.secondary))
    };
    let inner = block.inner(r);
    f.render_widget(block, r);
    let inner = if boxed { inset(inner, 1, 0) } else { inner };
    let rows = Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).split(inner);
    let inner = rows[0];
    if a.online.visible && a.online.has_playback_track() {
        let label = a.text("[G 下载]", "[G Download]");
        let width = Line::from(label).width() as u16;
        let columns =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(width)]).split(rows[1]);
        volume_control(f, a, columns[0], p);
        button(f, a, columns[1], label, Action::OnlineDownload, p);
    } else {
        volume_control(f, a, rows[1], p);
    }
    let (state, title) = if let Some(title) = &a.audio_loading {
        (a.text("◌ 正在连接", "◌ CONNECTING"), title.clone())
    } else if let Some(player) = &a.player {
        (
            if player.paused {
                a.text("Ⅱ 已暂停", "Ⅱ PAUSED")
            } else {
                a.text("▶ 正在播放", "▶ PLAYING")
            },
            clean(&player.title),
        )
    } else {
        let selection = if a.online.visible && a.online.showing_soda() {
            a.online.soda.selected_song().map(|song| clean(&song.title))
        } else if a.online.visible {
            a.online_result_tracks()
                .get(a.online.selected)
                .map(|track| clean(&track.title))
        } else {
            selected(a).map(|v| name(v, if a.track_view() { "title" } else { "name" }))
        };
        (
            a.text("■ 待播放", "■ READY"),
            selection.unwrap_or_else(|| {
                a.text("选择音乐，开始收听", "Select music to start listening")
                    .into()
            }),
        )
    };
    if a.config.professional && inner.height >= 6 {
        if player_lyrics == PlayerLyrics::Below {
            let rows = Layout::vertical([
                Constraint::Length(4),
                Constraint::Min(3),
                Constraint::Length(3),
            ])
            .spacing(1)
            .split(inner);
            text(f, line(rows[0], 0), state, p.secondary);
            text(f, line(rows[0], 1), title, p.accent);
            text(f, line(rows[0], 3), a.media.artist.clone(), p.dim);
            lyrics(f, a, rows[1], p, false);
            playback_controls(f, a, rows[2], p);
        } else {
            let (details, lyric_area) = if player_lyrics == PlayerLyrics::Beside {
                // Keep all four transport buttons visible before allocating space to lyrics.
                let details_width = (inner.width / 5 * 2).max(28);
                let cols =
                    Layout::horizontal([Constraint::Length(details_width), Constraint::Min(1)])
                        .spacing(2)
                        .split(inner);
                (cols[0], Some(cols[1]))
            } else {
                (inner, None)
            };
            text(f, line(details, 0), state, p.secondary);
            text(f, line(details, 1), title, p.accent);
            let artist_row = if details.height >= 7 { 3 } else { 2 };
            text(f, line(details, artist_row), a.media.artist.clone(), p.dim);
            playback_controls(
                f,
                a,
                Rect::new(
                    details.x,
                    details.bottom().saturating_sub(3),
                    details.width,
                    3,
                ),
                p,
            );
            if let Some(area) = lyric_area {
                lyrics(f, a, area, p, false);
            }
        }
    } else {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(format!("{state} · "), Style::default().fg(p.secondary)),
                Span::styled(
                    title,
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                ),
            ])),
            line(inner, 0),
        );
        playback_controls(
            f,
            a,
            Rect::new(
                inner.x,
                inner.y + 1,
                inner.width,
                inner.height.saturating_sub(1),
            ),
            p,
        );
    }
}

fn lyrics(f: &mut Frame, a: &mut App, r: Rect, p: Palette, boxed: bool) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    let title = if a.lyrics_follow && a.active_lyric().is_some() {
        a.text("歌词 · 同步", "Lyrics · synced")
    } else {
        a.text("歌词", "Lyrics")
    }
    .to_owned();
    let block = if boxed {
        pane(title, p, false)
    } else {
        Block::default()
            .title(title)
            .title_style(Style::default().fg(p.secondary))
    };
    let inner = block.inner(r);
    f.render_widget(block, r);
    if a.media.lyrics.is_empty() {
        let message = if a.media.loading {
            a.text("加载歌词…", "Loading lyrics…")
        } else if a.media.lyric_error {
            a.text("歌词暂不可用", "Lyrics unavailable")
        } else {
            a.text("暂无歌词", "No lyrics")
        };
        text(f, line(inner, 0), message, p.dim);
        return;
    }
    let active = a.active_lyric();
    if a.lyrics_follow
        && let Some(index) = active
    {
        a.lyric_scroll = a
            .media
            .lyrics
            .iter()
            .take(index)
            .map(|s| {
                Paragraph::new(s.as_str())
                    .wrap(Wrap { trim: false })
                    .line_count(inner.width.max(1))
                    .max(1)
            })
            .sum::<usize>()
            .saturating_sub(inner.height as usize / 2);
    }
    let count: usize = a
        .media
        .lyrics
        .iter()
        .map(|s| {
            Paragraph::new(s.as_str())
                .wrap(Wrap { trim: false })
                .line_count(inner.width.max(1))
                .max(1)
        })
        .sum();
    a.lyric_scroll = a
        .lyric_scroll
        .min(count.saturating_sub(inner.height as usize));
    let lines: Vec<_> = a
        .media
        .lyrics
        .iter()
        .enumerate()
        .map(|(i, s)| {
            Line::from(Span::styled(
                s.clone(),
                if active == Some(i) {
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(p.dim)
                },
            ))
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((a.lyric_scroll.min(u16::MAX as usize) as u16, 0))
            .style(Style::default().fg(p.fg)),
        inner,
    );
    a.hits.push((inner, Action::LyricsScroll(0)));
    let mut row = 0usize;
    for (index, lyric) in a.media.lyrics.iter().enumerate() {
        let height = Paragraph::new(lyric.as_str())
            .wrap(Wrap { trim: false })
            .line_count(inner.width.max(1))
            .max(1);
        let start = row.max(a.lyric_scroll);
        let end = (row + height).min(a.lyric_scroll + inner.height as usize);
        if start < end && a.media.times.get(index).copied().flatten().is_some() {
            a.hits.push((
                Rect::new(
                    inner.x,
                    inner.y + (start - a.lyric_scroll) as u16,
                    inner.width,
                    (end - start) as u16,
                ),
                Action::LyricLine(index),
            ));
        }
        row += height;
    }
}
fn media_sidebar(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    lyrics(f, a, r, p, true);
}
fn clock(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "--:--".into();
    }
    format!("{}:{:02}", seconds as u64 / 60, seconds as u64 % 60)
}
fn playback_controls(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let toggle = if a.player.as_ref().is_some_and(|v| !v.paused) {
        "[ Ⅱ ]"
    } else {
        "[ ▶ ]"
    };
    buttons(
        f,
        a,
        line(r, 0),
        vec![
            ("[ ‹‹ ]".into(), Action::PreviousTrack),
            (toggle.into(), Action::Pause),
            ("[ ■ ]".into(), Action::Stop),
            ("[ ›› ]".into(), Action::NextTrack),
        ],
        p,
    );
    if r.height >= 2 {
        let timeline = a.player.as_ref().map(|p| p.timeline).unwrap_or_default();
        let cols = Layout::horizontal([
            Constraint::Length(6),
            Constraint::Min(1),
            Constraint::Length(7),
        ])
        .split(line(r, 1));
        let fraction = a
            .seek_drag
            .unwrap_or(if timeline.duration > 0.0 {
                timeline.position / timeline.duration
            } else {
                0.0
            })
            .clamp(0.0, 1.0);
        text(
            f,
            cols[0],
            if timeline.duration > 0.0 {
                clock(fraction * timeline.duration)
            } else {
                "--:--".into()
            },
            p.dim,
        );
        text(
            f,
            cols[2],
            if timeline.duration > 0.0 {
                format!(" {}", clock(timeline.duration))
            } else {
                " --:--".into()
            },
            p.dim,
        );
        let width = cols[1].width;
        let spans: Vec<_> = (0..width)
            .map(|x| {
                Span::styled(
                    if (x as f64) < fraction * width as f64 {
                        "━"
                    } else {
                        "─"
                    },
                    Style::default().fg(if (x as f64) < fraction * width as f64 {
                        p.accent
                    } else {
                        p.edge
                    }),
                )
            })
            .collect();
        f.render_widget(Paragraph::new(Line::from(spans)), cols[1]);
        if timeline.duration > 0.0 && width > 1 {
            a.seek_rect = Some(cols[1]);
            for x in 0..width {
                a.hits.push((
                    Rect::new(cols[1].x + x, cols[1].y, 1, 1),
                    Action::Seek(bar_fraction(cols[1], cols[1].x + x)),
                ));
            }
        }
    }
    if r.height >= 3 {
        let controls = Layout::horizontal([Constraint::Percentage(50); 2]).split(line(r, 2));
        let mode = a.config.playback_mode.label(a.config.english);
        let mode_label = format!("[ O {mode} ▾ ]");
        let mode_label =
            if Line::from(mode_label.as_str()).width() <= usize::from(controls[0].width) {
                mode_label
            } else {
                format!("{} ▾", ellipsize(mode, controls[0].width.saturating_sub(2)))
            };
        button(
            f,
            a,
            controls[0],
            &mode_label,
            Action::TogglePlaybackMenu(PlaybackMenu::Mode),
            p,
        );

        let effect = crate::effects::Effect::from_index(a.config.audio_effect);
        let name = effect.label(a.config.english);
        let label = format!("[ E {name} ▾ ]");
        let label = if Line::from(label.as_str()).width() <= usize::from(controls[1].width) {
            label
        } else {
            let short = if a.config.english && effect == crate::effects::Effect::Panorama {
                "Panorama"
            } else {
                name
            };
            format!(
                "{} ▾",
                ellipsize(short, controls[1].width.saturating_sub(2))
            )
        };
        button(
            f,
            a,
            controls[1],
            &label,
            Action::TogglePlaybackMenu(PlaybackMenu::Effect),
            p,
        );
    }
}
fn volume_control(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let volume = a.volume();
    let level = format!(" {volume:3}% + ");
    let level_width = Line::from(level.as_str()).width() as u16;
    let button_width = 3;
    let bar_width = r.width.saturating_sub(button_width + level_width).min(10);
    if bar_width < 2 || r.height == 0 {
        return;
    }
    let minus = Rect::new(r.x, r.y, button_width, 1);
    button(f, a, minus, " − ", Action::Volume(-5), p);
    let bar = Rect::new(minus.right(), r.y, bar_width, 1);
    let filled = (volume * bar_width).div_ceil(100);
    for column in bar.x..bar.right() {
        let cell = Rect::new(column, bar.y, 1, 1);
        text(
            f,
            cell,
            if column - bar.x < filled {
                "▰"
            } else {
                "▱"
            },
            p.accent,
        );
        a.hits.push((cell, Action::VolumeAt(bar, column)));
    }
    let level_rect = Rect::new(bar.right(), r.y, level_width, 1);
    text(f, level_rect, level, p.accent);
    a.hits.push((
        Rect::new(level_rect.right() - button_width, r.y, button_width, 1),
        Action::Volume(5),
    ));
}
#[cfg(test)]
pub(crate) fn draw_playback_menu_for_test(f: &mut Frame, a: &mut App, area: Rect) {
    playback_menu(f, a, area, palette(a.config.theme));
}

fn playback_menu(f: &mut Frame, a: &mut App, area: Rect, p: Palette) {
    let Some((menu, offset)) = a.playback_menu else {
        return;
    };
    let Some(anchor) = a.hits.iter().find_map(|&(rect, action)| {
        matches!(action, Action::TogglePlaybackMenu(kind) if kind == menu).then_some(rect)
    }) else {
        a.playback_menu = None;
        return;
    };
    let count = menu.option_count();
    let wanted = count as u16 + 2;
    let above = anchor.y.saturating_sub(area.y);
    let below = area.bottom().saturating_sub(anchor.bottom());
    let open_above = below < wanted && above > below;
    let height = wanted.min(if open_above { above } else { below });
    if height < 3 {
        a.playback_menu = None;
        return;
    }
    let y = if open_above {
        anchor.y - height
    } else {
        anchor.bottom()
    };
    let title = match menu {
        PlaybackMenu::Mode => a.text("播放模式", "Playback mode"),
        PlaybackMenu::Effect => a.text("音效", "Audio effects"),
    };
    let english = a.config.english;
    let label_width = (0..count)
        .map(|index| Line::from(menu.label(index, english)).width())
        .max()
        .unwrap_or_default();
    let width = ((label_width + 4).max(Line::from(title).width() + 4) as u16)
        .max(anchor.width)
        .min(area.width);
    let rect = Rect::new(anchor.x.min(area.right() - width), y, width, height);
    a.hits.push((rect, Action::PlaybackMenuSurface));
    f.render_widget(Clear, rect);
    let block = pane(title.into(), p, true);
    let inner = block.inner(rect);
    f.render_widget(block, rect);

    let visible = usize::from(inner.height);
    let offset = offset.min(count - visible);
    a.playback_menu = Some((menu, offset));
    let selected = menu.selected(&a.config);
    for row in 0..visible {
        let index = offset + row;
        let active = index == selected;
        let mark = if active { "✓ " } else { "  " };
        let style = if active {
            Style::default().fg(p.accent).bg(p.selected)
        } else {
            Style::default().fg(p.fg)
        };
        let item = line(inner, row as u16);
        f.render_widget(
            Paragraph::new(format!("{mark}{}", menu.label(index, english))).style(style),
            item,
        );
        a.hits.push((item, Action::SelectPlaybackOption(index)));
    }
    if visible < count {
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(Some("↑"))
                .end_symbol(Some("↓")),
            rect,
            &mut ScrollbarState::new(count - visible + 1)
                .position(offset)
                .viewport_content_length(visible),
        );
    }
}
fn tabs(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let order = a.category_order;
    let widths = order.map(|id| Line::from(label(a, id)).width() as u16 + 4);
    let selected = a.category_position();
    let mut start = 0;
    while start < selected
        && widths[start..=selected].iter().sum::<u16>() + (selected - start) as u16 * 2 > r.width
    {
        start += 1;
    }
    let mut x = r.x;
    for (&i, width) in order.iter().zip(widths).skip(start) {
        if x >= r.right() {
            break;
        }
        let width = width.min(r.right() - x);
        let cell = Rect::new(x, r.y, width, r.height.min(1));
        let text = format!(
            " {} {} ",
            if a.section == i { "›" } else { " " },
            label(a, i)
        );
        let style = if a.section == i {
            Style::default()
                .fg(p.accent)
                .bg(p.selected)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.dim)
        };
        f.render_widget(Paragraph::new(text).style(style), cell);
        a.hits.push((cell, Action::Section(i)));
        x = x.saturating_add(width + 2);
    }
}
fn title(a: &App) -> String {
    if let Some(detail) = &a.detail {
        format!("{} / {}", label(a, a.section), detail.name)
    } else if let Some(query) = &a.query {
        format!("{} / {}", a.text("搜索", "Search"), clean(query))
    } else {
        format!("{} · {}", label(a, a.section), a.view().total)
    }
}
fn pagination(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let cols = Layout::horizontal([
        Constraint::Length(3),
        Constraint::Min(1),
        Constraint::Length(3),
    ])
    .split(r);
    let view = a.view();
    let page = view.page.max(1);
    let pages = view.total.div_ceil(50).max(1);
    let text = if a.config.english {
        format!("{page} / {pages} · {} total", view.total)
    } else {
        format!("第 {page} / {pages} 页 · 共 {} 条", view.total)
    };
    f.render_widget(
        Paragraph::new(text)
            .alignment(Alignment::Center)
            .style(Style::default().fg(p.dim)),
        cols[1],
    );
    if page > 1 {
        button(f, a, cols[0], " ‹ ", Action::Previous, p);
    }
    if page < pages {
        button(f, a, cols[2], " › ", Action::Next, p);
    }
}
fn empty(f: &mut Frame, a: &App, r: Rect, p: Palette) {
    let message = if a.busy {
        a.text("正在加载…", "Loading…")
    } else if a.error {
        a.text("加载失败", "Unable to load")
    } else if a.section == PLAYLISTS {
        if a.detail.is_some() {
            a.text(
                "从曲库选歌，按 A 加入",
                "Select a song in the library and press A",
            )
        } else {
            a.text("按 N 新建歌单", "Press N to create a playlist")
        }
    } else {
        a.text("这里还没有音乐数据", "No music here yet")
    };
    f.render_widget(
        Paragraph::new(message)
            .alignment(Alignment::Center)
            .style(Style::default().fg(p.dim)),
        center(r, r.width, 1),
    );
}
fn library(f: &mut Frame, a: &mut App, r: Rect, p: Palette, boxed: bool, detailed: bool) {
    let add = (
        a.text("[A 加入歌单]", "[A Add to playlist]").into(),
        Action::PlaylistAdd,
    );
    let actions = if a.section == PLAYLISTS && a.detail.is_none() {
        let mut actions = vec![(a.text("[N 新建]", "[N New]").into(), Action::PlaylistNew)];
        if selected(a).is_some() {
            actions.extend([
                (
                    a.text("[C 改名]", "[C Rename]").into(),
                    Action::PlaylistRename,
                ),
                (
                    a.text("[D 删除]", "[D Delete]").into(),
                    Action::PlaylistDelete,
                ),
            ]);
        }
        actions
    } else if a.section == PLAYLISTS {
        let mut actions = vec![(a.text("[Esc 返回]", "[Esc Back]").into(), Action::Back)];
        if selected(a).is_some() {
            actions.extend([
                (
                    a.text("[D 移除]", "[D Remove]").into(),
                    Action::PlaylistDelete,
                ),
                (a.text("[A 加入]", "[A Add]").into(), Action::PlaylistAdd),
            ]);
        }
        actions
    } else if a.track_view() && selected(a).is_some() {
        vec![add]
    } else {
        Vec::new()
    };
    let parts = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(!actions.is_empty())),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(r);
    tabs(f, a, parts[0], p);
    buttons(f, a, parts[1], actions, p);
    let block = if boxed {
        pane(title(a), p, true)
    } else {
        Block::default()
            .title(title(a))
            .title_style(Style::default().fg(p.secondary))
    };
    let inner = block.inner(parts[2]);
    let track = a.track_view();
    let header_margin = u16::from(inner.height >= 8);
    let header_height = 1 + header_margin;
    let visible_rows = usize::from(inner.height.saturating_sub(header_height));
    if track {
        a.track_list_rows = visible_rows;
    }
    let widths = if track && detailed && r.width >= 56 {
        vec![
            Constraint::Length(4),
            Constraint::Percentage(42),
            Constraint::Percentage(28),
            Constraint::Min(8),
        ]
    } else {
        vec![
            Constraint::Length(4),
            Constraint::Percentage(64),
            Constraint::Min(8),
        ]
    };
    let mut headers = vec![
        "#".to_owned(),
        a.text(
            if track { "歌曲" } else { "名称" },
            if track { "Title" } else { "Name" },
        )
        .to_owned(),
        a.text(
            if track { "歌手" } else { "歌曲数" },
            if track { "Artist" } else { "Tracks" },
        )
        .to_owned(),
    ];
    if widths.len() == 4 {
        headers.push(a.text("专辑", "Album").into());
    }
    let base = a.view().page.max(1).saturating_sub(1) * 50;
    let rows: Vec<_> = a
        .view()
        .items
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let mut cells = vec![
                Cell::from(format!("{:02}", base + i as u64 + 1)).style(Style::default().fg(p.dim)),
                Cell::from(
                    if track && v["isFavorite"].as_bool().unwrap_or(a.section == FAVORITES) {
                        format!("★ {}", name(v, "title"))
                    } else {
                        name(v, if track { "title" } else { "name" })
                    },
                ),
            ];
            cells.push(
                Cell::from(if track {
                    artists(v)
                } else {
                    v["trackCount"]
                        .as_u64()
                        .map(|v| v.to_string())
                        .or_else(|| v["trackCount"].as_str().map(clean))
                        .unwrap_or_else(|| "—".into())
                })
                .style(Style::default().fg(p.dim)),
            );
            if widths.len() == 4 {
                cells.push(Cell::from(name(&v["album"], "name")).style(Style::default().fg(p.dim)));
            }
            Row::new(cells)
        })
        .collect();
    let table = Table::new(rows, widths)
        .header(
            Row::new(headers)
                .style(Style::default().fg(p.dim))
                .bottom_margin(header_margin),
        )
        .column_spacing(1)
        .block(block)
        .highlight_symbol("› ")
        .row_highlight_style(
            Style::default()
                .bg(p.selected)
                .fg(p.accent)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(table, parts[2], &mut a.view_mut().table);
    if a.view().items.is_empty() {
        empty(f, a, inner, p);
    }
    let offset = a.view().table.offset();
    for row in 0..visible_rows {
        if offset + row >= a.view().items.len() {
            break;
        }
        a.hits.push((
            Rect::new(
                inner.x,
                inner.y + header_height + row as u16,
                inner.width,
                1,
            ),
            Action::Row(offset + row),
        ));
    }
    pagination(f, a, parts[3], p);
}
fn inspector(f: &mut Frame, a: &App, r: Rect, p: Palette, overview: bool) {
    if a.online.visible {
        let heading = a.text("选中信息", "Selection");
        let block = pane(heading.into(), p, false);
        let inner = inset(block.inner(r), 1, 0);
        f.render_widget(block, r);
        let selected = if a.online.showing_soda() {
            a.online.soda.selected_song().map(|song| {
                vec![
                    Line::from(clean(&song.title)),
                    Line::from(clean(&song.artists.join(" / "))),
                ]
            })
        } else if !a.online.sources_open {
            a.online_result_tracks()
                .get(a.online.selected)
                .map(|track| {
                    vec![
                        Line::from(clean(&track.title)),
                        Line::from(clean(&track.artist)),
                        Line::from(clean(&track.album)),
                    ]
                })
        } else {
            None
        };
        if let Some(lines) = selected {
            f.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .style(Style::default().fg(p.dim)),
                inner,
            );
        }
        return;
    }
    let block = pane(
        a.text(
            if overview {
                "曲库概览"
            } else {
                "选中信息"
            },
            if overview {
                "Library overview"
            } else {
                "Selection"
            },
        )
        .into(),
        p,
        false,
    );
    let inner = inset(block.inner(r), 1, 0);
    f.render_widget(block, r);
    let mut lines = vec![];
    if overview {
        for i in a.category_order {
            lines.push(Line::from(vec![
                Span::styled(format!("{:<8}", label(a, i)), Style::default().fg(p.dim)),
                Span::styled(
                    if a.views[i].loaded {
                        a.views[i].total.to_string()
                    } else {
                        "—".into()
                    },
                    Style::default().fg(p.accent),
                ),
            ]));
        }
        lines.push(Line::from(""));
    }
    if let Some(v) = selected(a) {
        lines.push(Line::from(Span::styled(
            name(v, if a.track_view() { "title" } else { "name" }),
            Style::default().fg(p.accent),
        )));
        lines.push(Line::from(""));
        if a.track_view() {
            lines.push(Line::from(artists(v)));
            lines.push(Line::from(name(&v["album"], "name")));
            lines.push(Line::from(name(&v["audioSpec"], "format")));
        }
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(p.dim)),
        inner,
    );
}
fn settings(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let modal = center(
        r,
        64,
        if a.online.visible && a.connected {
            22
        } else {
            20
        },
    );
    f.render_widget(Clear, modal);
    let block = pane(a.text("设置", "Settings").into(), p, true);
    let inner = inset(block.inner(modal), 2, 1);
    f.render_widget(block, modal);
    button(
        f,
        a,
        Rect::new(modal.right().saturating_sub(5), modal.y, 3, 1),
        " × ",
        Action::CloseModal,
        p,
    );
    let display = if a.config.professional {
        a.text("专业", "Full")
    } else {
        a.text("极简", "Minimal")
    };
    let language = if a.config.english {
        "English"
    } else {
        "简体中文"
    };
    let remember = if a.config.remember_location {
        a.text("开启", "On")
    } else {
        a.text("关闭", "Off")
    };
    let (network_label, network_value) = if a.online.visible {
        let default = a.text(
            "系统默认",
            if inner.width < 33 {
                "System"
            } else {
                "System default"
            },
        );
        (
            a.text("HTTP 代理", "HTTP proxy"),
            a.config
                .active_online_proxy()
                .unwrap_or_else(|| default.to_owned()),
        )
    } else {
        (
            a.text("局域网 HTTP", "LAN HTTP"),
            if a.config.allow_lan_http {
                a.text("允许", "Allow")
            } else {
                a.text("关闭", "Off")
            }
            .to_owned(),
        )
    };
    let mut rows = vec![
        (
            1,
            a.text("配色", "Color palette"),
            THEMES[a.config.theme % 5].into(),
        ),
        (
            2,
            a.text("布局", "Layout"),
            LAYOUTS[a.config.layout % 4].into(),
        ),
        (3, a.text("显示", "Display"), display.into()),
        (4, a.text("语言", "Language"), language.into()),
        (7, a.text("记忆位置", "Remember"), remember.into()),
        (11, network_label, network_value),
    ];
    if a.connected {
        rows.push((
            12,
            a.text("账户", "Account"),
            a.text("断开连接", "Disconnect").into(),
        ));
    }
    let count = rows.len();
    let selected = a.settings.unwrap_or(0);
    for (y, heading) in [
        (0, a.text("外观", "Appearance")),
        (6, a.text("使用习惯", "Preferences")),
        (10, a.text("连接与账户", "Connection & account")),
    ] {
        text(f, line(inner, y), heading, p.secondary);
    }
    for (i, (y, label, value)) in rows.into_iter().enumerate() {
        let row = line(inner, y);
        let active = i == selected;
        let cols = Layout::horizontal([
            Constraint::Length(15),
            Constraint::Length(2),
            Constraint::Min(11),
            Constraint::Length(2),
        ])
        .split(row);
        f.render_widget(
            Paragraph::new(format!("{} {label}", if active { "›" } else { " " }))
                .style(Style::default().fg(if active { p.accent } else { p.dim })),
            cols[0],
        );
        f.render_widget(
            Paragraph::new(ellipsize(&value, cols[2].width))
                .alignment(Alignment::Center)
                .style(
                    Style::default()
                        .fg(p.fg)
                        .bg(if active { p.selected } else { p.bg }),
                ),
            cols[2],
        );
        a.hits.push((row, Action::Setting(i)));
        if i == LAN_HTTP_SETTING && a.online.visible {
            a.hits.push((cols[2], Action::OnlineProxy));
        }
        if i < DISCONNECT_SETTING {
            button(f, a, cols[1], "‹ ", Action::ChangeSetting(i, -1), p);
            button(f, a, cols[3], " ›", Action::ChangeSetting(i, 1), p);
        } else {
            a.hits.push((cols[2], Action::Disconnect));
        }
    }
    if a.online.visible {
        let row = line(inner, if a.connected { 13 } else { 12 });
        let label = a.text("下载设置 ›", "Download settings ›");
        let decorated = format!("{} {label}", if selected == count { "▸" } else { " " });
        button(f, a, row, &decorated, Action::OnlineStorage, p);
    }
    if selected == LAN_HTTP_SETTING && !a.online.visible {
        f.render_widget(
            Paragraph::new(a.text(
                "HTTP 明文传输凭据，仅用于可信局域网。下次连接生效。",
                "HTTP sends credentials in cleartext. Trusted LAN only. Applies on reconnect.",
            ))
            .wrap(Wrap { trim: true })
            .style(Style::default().fg(Color::Yellow)),
            Rect::new(inner.x, inner.y + 13, inner.width, 3),
        );
    }
    text(
        f,
        line(inner, inner.height.saturating_sub(1)),
        a.text(
            "↑↓ 选择 ←→ 更改 ↵ 确认 Esc",
            "↑↓ Select ←→ Edit ↵ Apply Esc",
        ),
        p.dim,
    );
}
fn help_modal(f: &mut Frame, a: &mut App, r: Rect, p: Palette) {
    let modal = center(r, 84, 29);
    f.render_widget(Clear, modal);
    let block = pane(a.text("快捷键", "Keyboard shortcuts").into(), p, true);
    let inner = inset(block.inner(modal), 2, 0);
    f.render_widget(block, modal);
    button(
        f,
        a,
        Rect::new(modal.right().saturating_sub(5), modal.y, 3, 1),
        " × ",
        Action::CloseModal,
        p,
    );
    let heading = |label: &str| {
        Line::styled(
            label.to_owned(),
            Style::default()
                .fg(p.secondary)
                .add_modifier(Modifier::BOLD),
        )
    };
    let shortcut = |key: &str, description: &str| {
        let key = if inner.width >= 60 {
            format!("{key:<24}")
        } else {
            format!("{key}  ")
        };
        Line::from(vec![
            Span::styled(key, Style::default().fg(p.accent)),
            Span::raw(description.to_owned()),
        ])
    };
    let mut lines = Vec::new();
    let mut group = |label: &str, shortcuts: &[(&str, &str)]| {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.push(heading(label));
        lines.extend(
            shortcuts
                .iter()
                .map(|(key, description)| shortcut(key, description)),
        );
    };
    group(
        a.text("界面与导航", "Interface & navigation"),
        &[
            ("F2", a.text("切换 FN / 洛雪", "Switch FN / LX")),
            ("P", a.text("打开设置", "Open settings")),
            ("M", a.text("切换极简 / 专业", "Toggle minimal / full")),
            ("↑↓ / j k", a.text("选择条目", "Select item")),
            ("F6", a.text("播放历史", "Playback history")),
            ("Esc", a.text("返回或取消", "Back or cancel")),
            (
                "Q / Ctrl+C",
                a.text("退出，输入时用 Ctrl+C", "Quit, use Ctrl+C while typing"),
            ),
        ],
    );
    group(
        a.text("播放与歌词", "Playback & lyrics"),
        &[
            (
                "Enter",
                a.text("播放 / 打开选中项", "Play / open selection"),
            ),
            ("Space", a.text("暂停或继续", "Pause or resume")),
            ("S", a.text("停止播放", "Stop playback")),
            ("[ / ]", a.text("上一首 / 下一首", "Previous / next track")),
            (
                "Ctrl+←→ / h l",
                a.text("快退 / 快进 5 秒", "Seek backward / forward 5 sec"),
            ),
            ("+ / -", a.text("调整音量", "Adjust volume")),
            (
                "O / Shift+O",
                a.text("正向 / 反向切换播放模式", "Cycle playback mode"),
            ),
            (
                "E / Shift+E",
                a.text("正向 / 反向切换音效", "Cycle audio effects"),
            ),
            ("Alt+↑ / ↓", a.text("滚动歌词", "Scroll lyrics")),
            ("Alt+Home", a.text("恢复歌词跟随", "Resume lyric following")),
        ],
    );
    if a.online.visible {
        group(
            a.text("发现与歌单", "Discover & playlists"),
            &[
                ("/ · R", a.text("搜索 / 刷新", "Search / refresh")),
                (
                    "V / T",
                    a.text("发现 / 切换平台", "Discover / switch platform"),
                ),
                ("PgUp / PgDn", a.text("快速移动", "Move through results")),
                (
                    "B / A / N",
                    a.text("歌单 / 收藏 / 新建歌单", "Playlists / save / new playlist"),
                ),
                (
                    "D / Delete",
                    a.text("删除歌单 / 移除歌曲", "Delete playlist / remove track"),
                ),
                ("G", a.text("下载当前歌曲", "Download current track")),
                (
                    "P",
                    a.text("设置中打开下载设置", "Open download settings from Settings"),
                ),
            ],
        );
        group(
            a.text("音源管理", "Music sources"),
            &[
                (
                    "I / F",
                    a.text("导入音源 / 音源列表", "Import / list sources"),
                ),
                (
                    "Enter / X",
                    a.text("启用 / 停用所选音源", "Enable / disable selected source"),
                ),
                (
                    "H / L / W",
                    a.text(
                        "检测 / 音质上限 / 备用音源",
                        "Test / quality limit / backup source",
                    ),
                ),
                ("Y", a.text("云端音源地址", "Cloud source URL")),
                (
                    "C / U / D",
                    a.text("改名 / 换脚本 / 删除", "Rename / replace script / delete"),
                ),
            ],
        );
    } else {
        group(
            a.text("曲库与歌单", "Library & playlists"),
            &[
                ("1…6", a.text("切换曲库分类", "Select library category")),
                (
                    "Tab / Shift+Tab",
                    a.text("切换分类或表单焦点", "Change category or form focus"),
                ),
                (
                    "Alt+← / → / H L",
                    a.text("移动当前分类", "Reorder current category"),
                ),
                (
                    "← / → / h l",
                    a.text("上一页 / 下一页", "Previous / next page"),
                ),
                (
                    "PgUp / PgDn",
                    a.text("上一页 / 下一页", "Previous / next page"),
                ),
                ("/ · R", a.text("搜索 / 刷新", "Search / refresh")),
                ("F", a.text("收藏 / 取消收藏", "Toggle favorite")),
                ("A", a.text("将歌曲加入歌单", "Add track to playlist")),
                (
                    "N / C / D",
                    a.text(
                        "新建 / 改名 / 删除或移除",
                        "Create / rename / delete or remove",
                    ),
                ),
            ],
        );
    }
    let content = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(1),
    );
    let paragraph = Paragraph::new(lines)
        .style(Style::default().fg(p.fg))
        .wrap(Wrap { trim: true });
    let max_scroll = paragraph
        .line_count(content.width)
        .saturating_sub(usize::from(content.height)) as u16;
    a.help_scroll = a.help_scroll.min(max_scroll);
    f.render_widget(paragraph.scroll((a.help_scroll, 0)), content);

    let footer = Layout::horizontal([
        Constraint::Length(3),
        Constraint::Min(1),
        Constraint::Length(3),
    ])
    .split(line(inner, content.height));
    if a.help_scroll > 0 {
        button(f, a, footer[0], " ↑ ", Action::ScrollHelp(-8), p);
    }
    if a.help_scroll < max_scroll {
        button(f, a, footer[2], " ↓ ", Action::ScrollHelp(8), p);
    }
    f.render_widget(
        Paragraph::new(a.text("↑↓ 滚动 · Esc 返回", "↑↓ Scroll · Esc Back"))
            .alignment(Alignment::Center)
            .style(Style::default().fg(p.dim)),
        footer[1],
    );
}
fn search(frame: &mut Frame, app: &mut App, area: Rect, p: Palette) {
    let modal = center(area, 64, 7);
    frame.render_widget(Clear, modal);
    let title = app.text("搜索歌曲", "Search songs");
    let block = pane(title.into(), p, true);
    let inner = block.inner(modal);
    frame.render_widget(block, modal);
    let row = line(inner, 1);
    text(frame, row, " / ", p.accent);
    let hits = input_line(
        frame,
        Rect::new(row.x + 3, row.y, row.width.saturating_sub(3), row.height),
        &app.search_input,
        &mut app.search_caret,
        false,
        true,
        Style::default().fg(p.accent),
    );
    app.hits.extend(
        hits.into_iter()
            .map(|(rect, offset)| (rect, Action::InputCaret(InputField::Search, offset))),
    );
    text(
        frame,
        line(inner, 3),
        app.text(
            " Enter 搜索 · Esc 取消 · Ctrl+U 清空",
            " Enter Search · Esc Cancel · Ctrl+U Clear",
        ),
        p.fg,
    );
}

fn playlist_dialog(f: &mut Frame, a: &mut App, area: Rect, p: Palette) {
    let Some(dialog) = &a.playlist_dialog else {
        return;
    };
    let (title, height) = match dialog {
        PlaylistDialog::Name { id: Some(_), .. } => (a.text("重命名歌单", "Rename playlist"), 7),
        PlaylistDialog::Name { track: Some(_), .. } => (
            a.text("新建歌单并添加歌曲", "Create playlist and add track"),
            7,
        ),
        PlaylistDialog::Name { .. } => (a.text("新建歌单", "New playlist"), 7),
        PlaylistDialog::Pick { .. } => (
            a.text("选择要加入的歌单", "Add to playlist"),
            a.playlists.len().min(9) as u16 + 5,
        ),
        PlaylistDialog::Delete {
            track_guid: Some(_),
            ..
        } => (a.text("从歌单移除歌曲？", "Remove track from playlist?"), 7),
        PlaylistDialog::Delete { .. } => (a.text("删除歌单？", "Delete playlist?"), 7),
    };
    let modal = center(area, 64, height);
    f.render_widget(Clear, modal);
    let block = pane(title.into(), p, true);
    let inner = inset(block.inner(modal), 1, 0);
    f.render_widget(block, modal);
    let parts = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(inner);
    let mut pick_rows = None;
    match &mut a.playlist_dialog {
        Some(PlaylistDialog::Name { input, caret, .. }) => {
            let hits = input_line(
                f,
                line(parts[1], 0),
                input,
                caret,
                false,
                true,
                Style::default().fg(p.accent),
            );
            a.hits.extend(hits.into_iter().map(|(rect, offset)| {
                (rect, Action::InputCaret(InputField::PlaylistName, offset))
            }));
        }
        Some(PlaylistDialog::Pick { track, cursor }) => {
            text(f, parts[0], name(track, "title"), p.dim);
            let list = List::new(
                a.playlists
                    .iter()
                    .map(|playlist| ListItem::new(clean(&playlist.name))),
            )
            .highlight_symbol("› ")
            .highlight_style(Style::default().bg(p.selected).fg(p.accent));
            f.render_stateful_widget(list, parts[1], cursor);
            pick_rows = Some(cursor.offset());
        }
        Some(PlaylistDialog::Delete { name, .. }) => {
            text(f, parts[0], name.clone(), p.accent);
            text(
                f,
                parts[1],
                a.text("曲库里的原曲会保留。", "Songs stay in the library."),
                p.dim,
            );
        }
        None => return,
    }
    if let Some(offset) = pick_rows {
        for row in 0..usize::from(parts[1].height).min(a.playlists.len().saturating_sub(offset)) {
            a.hits.push((
                line(parts[1], row as u16),
                Action::PlaylistPick(offset + row),
            ));
        }
    }
    let confirm = match a.playlist_dialog {
        Some(PlaylistDialog::Delete {
            track_guid: Some(_),
            ..
        }) => a.text("[Enter 移除]", "[Enter Remove]"),
        Some(PlaylistDialog::Delete { .. }) => a.text("[Enter 删除]", "[Enter Delete]"),
        Some(PlaylistDialog::Pick { .. }) => a.text("[Enter 加入]", "[Enter Add]"),
        _ => a.text("[Enter 保存]", "[Enter Save]"),
    };
    buttons(
        f,
        a,
        parts[2],
        vec![
            (confirm.into(), Action::PlaylistConfirm),
            (
                a.text("[Esc 取消]", "[Esc Cancel]").into(),
                Action::CloseModal,
            ),
        ],
        p,
    );
}
