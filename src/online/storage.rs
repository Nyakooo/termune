use super::{Source, Track};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use symphonia::core::io::MediaSource;
use termune::{Result, hash_password, stream::AudioStream};

const MAX_FILE: u64 = 512 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    pub cache_enabled: bool,
    pub cache_path: String,
    pub download_path: String,
    pub filename: String,
}

impl Default for Storage {
    fn default() -> Self {
        Self {
            cache_enabled: false,
            cache_path: String::new(),
            download_path: String::new(),
            filename: "{artist} - {title}".into(),
        }
    }
}

impl Storage {
    pub fn cache_dir(&self) -> Result<PathBuf> {
        if !self.cache_path.is_empty() {
            return Ok(path(&self.cache_path));
        }
        directories::ProjectDirs::from("", "", "termune")
            .map(|dirs| dirs.cache_dir().join("audio"))
            .ok_or_else(|| "无法确定默认音频缓存目录".into())
    }

    pub fn download_dir(&self) -> Result<PathBuf> {
        if !self.download_path.is_empty() {
            return Ok(path(&self.download_path));
        }
        let dirs = directories::UserDirs::new().ok_or("无法确定默认下载目录")?;
        Ok(dirs
            .download_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dirs.home_dir().join("Downloads"))
            .join("Termune"))
    }

    pub fn cache_file(&self, source: &Source, track: &Track) -> Result<PathBuf> {
        let key = hash_password(&format!(
            "{}:{}:{}",
            hash_password(&source.code),
            track.platform,
            track.info["songmid"]
        ));
        Ok(self.cache_dir()?.join(key))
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
    pub(crate) fn from_file(file: File) -> Self {
        Self(Box::new(file))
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

struct Cache {
    stream: AudioStream,
    file: Option<tempfile::NamedTempFile>,
    path: PathBuf,
    ranges: Vec<std::ops::Range<u64>>,
    position: u64,
}

pub fn playback(
    source: &Source,
    track: &Track,
    settings: &Storage,
    proxy: Option<std::net::SocketAddr>,
) -> Result<Input> {
    let cache = settings.cache_file(source, track).ok();
    if let Some(path) = &cache
        && let Ok(file) = File::open(path)
    {
        return Ok(Input::from_file(file));
    }
    let (stream, _) = super::resolve(source, track, super::QUALITIES.len() - 1, proxy)?;
    if settings.cache_enabled
        && stream.byte_len().is_none_or(|len| len <= MAX_FILE)
        && let Some(path) = cache
        && let Some(dir) = path.parent()
        && fs::create_dir_all(dir).is_ok()
        && let Ok(file) = tempfile::NamedTempFile::new_in(dir)
    {
        return Ok(Input(Box::new(Cache {
            stream,
            file: Some(file),
            path,
            ranges: Vec::new(),
            position: 0,
        })));
    }
    Ok(Input(Box::new(stream)))
}

impl Cache {
    fn record(&mut self, start: u64, end: u64) {
        let first = self.ranges.partition_point(|range| range.end < start);
        let last = self.ranges.partition_point(|range| range.start <= end);
        if first == last {
            self.ranges.insert(first, start..end);
        } else {
            let start = start.min(self.ranges[first].start);
            let end = end.max(self.ranges[last - 1].end);
            self.ranges[first] = start..end;
            self.ranges.drain(first + 1..last);
        }
    }
}

impl Read for Cache {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let count = self.stream.read(buffer)?;
        let start = self.position;
        self.position += count as u64;
        let Some(file) = &mut self.file else {
            return Ok(count);
        };
        if count != 0 {
            if self.position > MAX_FILE
                || file
                    .seek(SeekFrom::Start(start))
                    .and_then(|_| file.write_all(&buffer[..count]))
                    .is_err()
            {
                self.file = None;
                return Ok(count);
            }
            self.record(start, self.position);
        }
        let length = self
            .stream
            .byte_len()
            .or_else(|| (count == 0).then_some(self.position));
        // Probing and seeking can read ranges out of order. Publish only when every byte is present.
        if let [range] = self.ranges.as_slice()
            && range.start == 0
            && length == Some(range.end)
            && let Some(file) = self.file.take()
        {
            let _ = file.persist_noclobber(&self.path);
        }
        Ok(count)
    }
}

impl Seek for Cache {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.position = self.stream.seek(position)?;
        Ok(self.position)
    }
}

impl MediaSource for Cache {
    fn is_seekable(&self) -> bool {
        self.stream.is_seekable()
    }
    fn byte_len(&self) -> Option<u64> {
        self.stream.byte_len()
    }
}

pub fn download(
    source: &Source,
    track: &Track,
    settings: &Storage,
    proxy: Option<std::net::SocketAddr>,
) -> Result<PathBuf> {
    let dir = settings.download_dir()?;
    fs::create_dir_all(&dir).map_err(|_| "无法创建下载目录")?;
    let input: Box<dyn Read> = match settings
        .cache_file(source, track)
        .ok()
        .and_then(|path| File::open(path).ok())
    {
        Some(file) => Box::new(file),
        None => Box::new(super::resolve(source, track, super::QUALITIES.len() - 1, proxy)?.0),
    };
    let mut input = input.take(MAX_FILE + 1);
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
    let bytes = io::copy(&mut input, &mut file).map_err(|_| "下载音频或写入文件失败")?;
    if bytes + header.len() as u64 > MAX_FILE {
        return Err("音频超出单文件大小限制".into());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeking_during_playback_still_caches_the_complete_stream() {
        use std::{io::BufRead, net::TcpListener};
        use termune::stream::StreamSource;

        let data = b"0123456789";
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for start in [0, 6, 2] {
                let (socket, _) = listener.accept().unwrap();
                let mut socket = io::BufReader::new(socket);
                let mut line = String::new();
                let range = format!("range: bytes={start}-");
                let mut seen_range = false;
                while socket.read_line(&mut line).unwrap() != 0 && line != "\r\n" {
                    seen_range |= line.trim_end().eq_ignore_ascii_case(&range);
                    line.clear();
                }
                assert!(seen_range);
                let socket = socket.get_mut();
                let size = data.len() - start;
                write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Length: {size}\r\nContent-Range: bytes {start}-9/10\r\nConnection: close\r\n\r\n").unwrap();
                socket.write_all(&data[start..]).unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("cache");
        let mut cache = Cache {
            stream: StreamSource::Online(url.parse().unwrap()).open().unwrap(),
            file: Some(tempfile::NamedTempFile::new_in(temp.path()).unwrap()),
            path: path.clone(),
            ranges: Vec::new(),
            position: 0,
        };
        let mut read = [0; 4];
        cache.read_exact(&mut read[..2]).unwrap();
        assert_eq!(&read[..2], b"01");
        cache.seek(SeekFrom::Start(6)).unwrap();
        cache.read_exact(&mut read).unwrap();
        assert_eq!(&read, b"6789");
        assert!(!path.exists());
        cache.seek(SeekFrom::Start(2)).unwrap();
        cache.read_exact(&mut read).unwrap();
        assert_eq!(&read, b"2345");
        assert_eq!(fs::read(path).unwrap(), data);
        server.join().unwrap();
    }
}
