use super::{Source, Track};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use symphonia::core::io::MediaSource;
use termune::Result;

const MAX_FILE: u64 = 512 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    pub download_path: String,
    pub filename: String,
}

impl Default for Storage {
    fn default() -> Self {
        Self {
            download_path: String::new(),
            filename: "{artist} - {title}".into(),
        }
    }
}

impl Storage {
    pub fn download_dir(&self) -> Result<PathBuf> {
        if !self.download_path.is_empty() {
            return Ok(path(&self.download_path));
        }
        let dirs = directories::UserDirs::new().ok_or("无法确定默认下载目录")?;
        Ok(dirs
            .audio_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dirs.home_dir().join("Music"))
            .join("Termune"))
    }

    pub fn filename(&self, track: &Track, extension: &str) -> String {
        let mut remaining = self.filename.as_str();
        let mut name = String::new();
        while let Some((prefix, tail)) = remaining.split_once('{') {
            name.push_str(prefix);
            let Some((variable, suffix)) = tail.split_once('}') else {
                remaining = &remaining[prefix.len()..];
                break;
            };
            match variable {
                "title" => name.push_str(&track.title),
                "artist" => name.push_str(&track.artist),
                "album" => name.push_str(&track.album),
                "platform" => name.push_str(&track.platform),
                _ => {
                    name.push('{');
                    name.push_str(variable);
                    name.push('}');
                }
            }
            remaining = suffix;
        }
        name.push_str(remaining);
        let mut end = name.len().min(220);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let name: String = name[..end]
            .chars()
            .map(|c| {
                if c.is_control()
                    || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let name = name.trim_matches([' ', '.']);
        // Prefixing avoids reserved Windows device names (including names with an internal dot).
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        let reserved = matches!(stem.trim_end(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.get(3..).is_some_and(|n| {
                    matches!(
                        n,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                });
        if name.is_empty() {
            format!("track.{extension}")
        } else if reserved {
            format!("_{name}.{extension}")
        } else {
            format!("{name}.{extension}")
        }
    }
}

fn path(value: &str) -> PathBuf {
    if let Some(relative) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
        && let Some(dirs) = directories::BaseDirs::new()
    {
        return dirs.home_dir().join(relative);
    }
    PathBuf::from(value)
}

pub struct Input(Box<dyn MediaSource>);

impl Input {
    pub(crate) fn new(source: impl MediaSource + 'static) -> Self {
        Self(Box::new(source))
    }
}

impl Read for Input {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}
impl Seek for Input {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.0.seek(position)
    }
}
impl MediaSource for Input {
    fn is_seekable(&self) -> bool {
        self.0.is_seekable()
    }
    fn byte_len(&self) -> Option<u64> {
        self.0.byte_len()
    }
}

#[derive(Clone, Copy, Default)]
pub struct DownloadProgress {
    pub written: u64,
    pub total: Option<u64>,
    pub bytes_per_second: f64,
    pub last_write: Option<Instant>,
}

impl DownloadProgress {
    pub fn kilobytes_per_second(self) -> f64 {
        if self
            .last_write
            .is_some_and(|now| now.elapsed() < Duration::from_secs(1))
        {
            self.bytes_per_second / 1000.0
        } else {
            0.0
        }
    }
}

pub fn download(
    source: &Source,
    track: &Track,
    settings: &Storage,
    proxy: Option<&str>,
    progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf> {
    download_stream(track, settings, progress, || {
        super::Session::default()
            .resolve(source, track, super::QUALITIES.len() - 1, proxy)
            .map(|(stream, _)| stream)
    })
}

pub fn download_stream(
    track: &Track,
    settings: &Storage,
    mut progress: impl FnMut(DownloadProgress),
    open: impl FnOnce() -> Result<termune::stream::AudioStream>,
) -> Result<PathBuf> {
    let dir = settings.download_dir()?;
    fs::create_dir_all(&dir).map_err(|_| "无法创建下载目录")?;
    let stream = open()?;
    let total = stream.byte_len();
    if total.is_some_and(|size| size > MAX_FILE) {
        return Err("音频超出单文件大小限制".into());
    }
    let mut state = DownloadProgress {
        total,
        ..Default::default()
    };
    progress(state);
    let mut sample_started = Instant::now();
    let mut sample_written = 0;
    let mut report = |written| {
        let now = Instant::now();
        let elapsed = now.duration_since(sample_started);
        if elapsed >= Duration::from_millis(500) {
            state.bytes_per_second = (written - sample_written) as f64 / elapsed.as_secs_f64();
            sample_started = now;
            sample_written = written;
        }
        state.written = written;
        state.last_write = Some(now);
        progress(state);
    };
    let mut input = stream.take(MAX_FILE + 1);
    let mut header = [0; 16];
    input
        .read_exact(&mut header)
        .map_err(|_| "下载音频读取失败")?;
    let extension = match &header {
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [b'O', b'g', b'g', b'S', ..] => "ogg",
        [b'R', b'I', b'F', b'F', ..] if &header[8..12] == b"WAVE" => "wav",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "m4a",
        [b'I', b'D', b'3', ..] => "mp3",
        [255, marker, ..] if marker & 0xf6 == 0xf0 => "aac",
        [255, marker, ..] if marker & 0xe0 == 0xe0 => "mp3",
        _ => "audio",
    };
    let mut file = tempfile::NamedTempFile::new_in(&dir).map_err(|_| "无法创建下载文件")?;
    file.write_all(&header).map_err(|_| "下载文件写入失败")?;
    let mut written = header.len() as u64;
    report(written);
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("下载音频读取失败".into()),
        };
        if written + count as u64 > MAX_FILE {
            return Err("音频超出单文件大小限制".into());
        }
        file.write_all(&buffer[..count])
            .map_err(|_| "下载文件写入失败")?;
        written += count as u64;
        report(written);
    }
    let name = settings.filename(track, extension);
    for copy in 0..1000 {
        let destination = if copy == 0 {
            dir.join(&name)
        } else {
            let stem = name
                .strip_suffix(extension)
                .unwrap_or(&name)
                .trim_end_matches('.');
            dir.join(format!("{stem} ({copy}).{extension}"))
        };
        match file.persist_noclobber(&destination) {
            Ok(_) => return Ok(destination),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => file = error.file,
            Err(_) => return Err("无法保存下载文件".into()),
        }
    }
    Err("同名下载文件过多".into())
}
