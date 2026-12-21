// Windows System Media Transport Controls (GSMTC) bridge for the music island.
// All WinRT objects live on one dedicated MTA worker; the UI only ever reads a
// plain snapshot and posts small commands back.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession,
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

#[derive(Clone, Debug)]
pub struct Artwork {
    pub id: u64,
    pub bytes: Vec<u8>,
}

#[derive(Clone)]
pub struct Snapshot {
    pub active: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Friendly application name, e.g. 网易云音乐.
    pub source: String,
    pub raw_source: String,
    pub playing: bool,
    pub can_toggle: bool,
    pub can_next: bool,
    pub can_prev: bool,
    pub can_seek: bool,
    /// Position at `sampled`; extrapolated by paint() for a smooth clock.
    pub position_ms: i64,
    pub duration_ms: i64,
    pub sampled: Option<Instant>,
    pub art: Option<Arc<Artwork>>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            active: false,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            source: String::new(),
            raw_source: String::new(),
            playing: false,
            can_toggle: false,
            can_next: false,
            can_prev: false,
            can_seek: false,
            position_ms: 0,
            duration_ms: 0,
            sampled: None,
            art: None,
        }
    }
}

impl Snapshot {
    pub fn position_now(&self) -> i64 {
        let pos = if self.playing {
            // `sampled` is the instant this raw timeline value first appeared,
            // not the instant the worker last published it. Some players
            // (NetEase among them) only refresh Position every couple of
            // seconds; resetting the anchor on every poll made the clock climb
            // for 150 ms and snap back to the stale raw value.
            let elapsed = self.sampled.map(|t| t.elapsed().as_millis().min(3_000) as i64).unwrap_or(0);
            self.position_ms.saturating_add(elapsed)
        } else {
            self.position_ms
        };
        if self.duration_ms > 0 { pos.clamp(0, self.duration_ms) } else { pos.max(0) }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Command {
    Toggle,
    Next,
    Previous,
    Seek(i64),
}

static SNAPSHOT: OnceLock<Mutex<Snapshot>> = OnceLock::new();
static COMMANDS: OnceLock<Mutex<VecDeque<Command>>> = OnceLock::new();

fn snapshot_cell() -> &'static Mutex<Snapshot> {
    SNAPSHOT.get_or_init(|| Mutex::new(Snapshot::default()))
}

fn command_cell() -> &'static Mutex<VecDeque<Command>> {
    COMMANDS.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub fn snapshot() -> Snapshot {
    snapshot_cell().lock().map(|g| g.clone()).unwrap_or_default()
}

pub fn send(cmd: Command) {
    if let Ok(mut q) = command_cell().lock() {
        while q.len() >= 8 {
            q.pop_front();
        }
        q.push_back(cmd);
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^ (bytes.len() as u64).rotate_left(23)
}

fn friendly_source(raw: &str) -> String {
    let low = raw.to_lowercase();
    let known: &[(&str, &str)] = &[
        ("cloudmusic", "网易云音乐"),
        ("qqmusic", "QQ 音乐"),
        ("kugou", "酷狗音乐"),
        ("kuwo", "酷我音乐"),
        ("spotify", "Spotify"),
        ("zunemusic", "媒体播放器"),
        ("foobar", "foobar2000"),
        ("musicbee", "MusicBee"),
        ("aimp", "AIMP"),
        ("ytmdesktop", "YouTube Music"),
        ("applemusic", "Apple Music"),
        ("itunes", "iTunes"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        ("zen.exe", "Zen"),
        ("opera", "Opera"),
        ("vlc", "VLC"),
        ("potplayer", "PotPlayer"),
        ("bilibili", "哔哩哔哩"),
        ("qq", "QQ"),
    ];
    for (needle, name) in known {
        if low.contains(needle) {
            return (*name).to_string();
        }
    }
    // AUMIDs often carry the executable's path; show only its stem.
    raw.rsplit(['\\', '/']).next().unwrap_or(raw).trim_end_matches(".exe").to_string()
}

fn status_rank(s: Status) -> u8 {
    if s == Status::Playing { 5 }
    else if s == Status::Changing { 4 }
    else if s == Status::Paused { 3 }
    else if s == Status::Opened { 2 }
    else if s == Status::Stopped { 1 }
    else { 0 }
}

fn status_of(session: &GlobalSystemMediaTransportControlsSession) -> Status {
    session
        .GetPlaybackInfo()
        .and_then(|i| i.PlaybackStatus())
        .unwrap_or(Status::Closed)
}

fn pick_session(manager: &GlobalSystemMediaTransportControlsSessionManager) -> Option<GlobalSystemMediaTransportControlsSession> {
    let list = manager.GetSessions().ok()?;
    let mut best: Option<(u8, GlobalSystemMediaTransportControlsSession)> = None;
    for i in 0..list.Size().unwrap_or(0) {
        let Ok(session) = list.GetAt(i) else { continue };
        let rank = status_rank(status_of(&session));
        if rank == 0 && !session.GetPlaybackInfo().is_ok() {
            continue;
        }
        if best.as_ref().map(|(r, _)| rank > *r).unwrap_or(true) {
            best = Some((rank, session));
        }
    }
    best.map(|(_, s)| s)
}

fn thumbnail_bytes(session: &GlobalSystemMediaTransportControlsSession) -> Option<Vec<u8>> {
    // The property read has to happen on the same worker as the session itself.
    let props = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let thumb = props.Thumbnail().ok()?;
    let stream = thumb.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()? as usize;
    if size == 0 || size > 12 * 1024 * 1024 {
        return None;
    }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    let loaded = reader.LoadAsync(size as u32).ok()?.join().ok()? as usize;
    let mut bytes = vec![0u8; loaded];
    reader.ReadBytes(&mut bytes).ok()?;
    let _ = reader.Close();
    Some(bytes)
}

fn run_command(session: &GlobalSystemMediaTransportControlsSession, cmd: Command) {
    let (name, result) = match cmd {
        Command::Toggle => ("toggle", session.TryTogglePlayPauseAsync().and_then(|op| op.join())),
        Command::Next => ("next", session.TrySkipNextAsync().and_then(|op| op.join())),
        Command::Previous => ("previous", session.TrySkipPreviousAsync().and_then(|op| op.join())),
        Command::Seek(ms) => (
            "seek",
            session.TryChangePlaybackPositionAsync(ms.max(0).saturating_mul(10_000)).and_then(|op| op.join()),
        ),
    };
    match result {
        Ok(true) => super::log(&format!("island media: {name} accepted")),
        Ok(false) => super::log(&format!("island media: {name} declined by player")),
        Err(e) => super::log(&format!("island media: {name} failed: {e:?}")),
    }
}

fn worker() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let mut manager: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
    let mut last_connect_error = String::new();
    let mut last_status_log = String::new();
    let mut last_key = String::new();
    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();
    let mut raw_source = String::new();
    let mut art: Option<Arc<Artwork>> = None;
    let mut last_props: Option<Instant> = None;
    let mut timeline_owner = String::new();
    let mut last_raw_position: Option<i64> = None;
    let mut was_playing = false;
    let mut position_anchor: Option<Instant> = None;

    loop {
        if manager.is_none() {
            match GlobalSystemMediaTransportControlsSessionManager::RequestAsync().and_then(|op| op.join()) {
                Ok(m) => {
                    super::log("island media: GSMTC manager ready");
                    manager = Some(m);
                    last_connect_error.clear();
                }
                Err(e) => {
                    let msg = format!("{e:?}");
                    if msg != last_connect_error {
                        super::log(&format!("island media: manager request failed: {msg}"));
                        last_connect_error = msg;
                    }
                    std::thread::sleep(Duration::from_millis(900));
                    continue;
                }
            }
        }

        let mut pending: Vec<Command> = Vec::new();
        if let Ok(mut q) = command_cell().lock() {
            pending.extend(q.drain(..));
        }

        let session = manager.as_ref().and_then(pick_session);
        let Some(session) = session else {
            pending.clear();
            *snapshot_cell().lock().unwrap_or_else(|e| e.into_inner()) = Snapshot::default();
            last_props = None;
            timeline_owner.clear();
            last_raw_position = None;
            was_playing = false;
            position_anchor = None;
            last_key.clear();
            art = None;
            std::thread::sleep(Duration::from_millis(180));
            continue;
        };

        for cmd in pending {
            run_command(&session, cmd);
        }

        let info = session.GetPlaybackInfo().ok();
        let status = info.as_ref().and_then(|i| i.PlaybackStatus().ok()).unwrap_or(Status::Closed);
        let controls = info.as_ref().and_then(|i| i.Controls().ok());
        let can_toggle = controls.as_ref().and_then(|c| c.IsPlayPauseToggleEnabled().ok()).unwrap_or(false);
        let can_next = controls.as_ref().and_then(|c| c.IsNextEnabled().ok()).unwrap_or(false);
        let can_prev = controls.as_ref().and_then(|c| c.IsPreviousEnabled().ok()).unwrap_or(false);
        let can_seek = controls.as_ref().and_then(|c| c.IsPlaybackPositionEnabled().ok()).unwrap_or(false);
        let playing = status == Status::Playing;

        let now = Instant::now();
        if last_props.map(|t| now.duration_since(t) >= Duration::from_millis(420)).unwrap_or(true) {
            last_props = Some(now);
            if let Ok(props) = session.TryGetMediaPropertiesAsync().and_then(|op| op.join()) {
                let new_title = props.Title().map(|s| s.to_string()).unwrap_or_default();
                let new_artist = props.Artist().map(|s| s.to_string()).unwrap_or_default();
                let new_album = props.AlbumTitle().map(|s| s.to_string()).unwrap_or_default();
                let new_raw = session.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
                let key = format!("{new_raw}\u{1f}{new_title}\u{1f}{new_artist}\u{1f}{new_album}");
                if key != last_key {
                    art = None;
                    if !new_title.trim().is_empty() {
                        if let Some(bytes) = thumbnail_bytes(&session) {
                            let id = fnv1a(&bytes);
                            art = Some(Arc::new(Artwork { id, bytes }));
                        }
                    }
                    last_key = key;
                    super::log(&format!(
                        "island media: track {:?} — {:?} [{}] art={}",
                        new_title,
                        new_artist,
                        friendly_source(&new_raw),
                        art.as_ref().map(|a| a.bytes.len()).unwrap_or(0)
                    ));
                }
                title = new_title;
                artist = new_artist;
                album = new_album;
                raw_source = new_raw;
            }
        }

        let (mut position_ms, mut duration_ms) = (0i64, 0i64);
        if let Ok(tl) = session.GetTimelineProperties() {
            let start = tl.StartTime().map(|t| t.Duration).unwrap_or(0);
            let end = tl.EndTime().map(|t| t.Duration).unwrap_or(0);
            let pos = tl.Position().map(|t| t.Duration).unwrap_or(start);
            let dur = end.saturating_sub(start);
            duration_ms = dur / 10_000;
            position_ms = pos.saturating_sub(start).clamp(0, dur.max(0)) / 10_000;
            // Start extrapolating when a new raw value is observed, or when
            // playback (re)starts. Publishing the same raw value again must
            // leave the anchor alone so the interpolated clock keeps rising.
            let owner = format!("{raw_source}\x1f{title}\x1f{artist}");
            let owner_changed = owner != timeline_owner;
            if owner_changed {
                timeline_owner = owner;
                last_raw_position = None;
            }
            let raw_changed = last_raw_position != Some(position_ms);
            if playing {
                if raw_changed || !was_playing || owner_changed {
                    position_anchor = Some(Instant::now());
                }
            }
            last_raw_position = Some(position_ms);
        }
        was_playing = playing;

        let has_title = !title.trim().is_empty();
        let active = has_title || playing;
        let snap = Snapshot {
            active,
            title: title.clone(),
            artist: artist.clone(),
            album: album.clone(),
            source: friendly_source(&raw_source),
            raw_source: raw_source.clone(),
            playing,
            can_toggle,
            can_next,
            can_prev,
            can_seek: can_seek && duration_ms > 0,
            position_ms,
            duration_ms,
            sampled: position_anchor,
            art: art.clone(),
        };
        let status_log = format!("{raw_source}|{title}|{artist}|{playing}|{active}");
        if status_log != last_status_log {
            super::log(&format!(
                "island media: state playing={playing} active={active} title={title:?} artist={artist:?} controls=t/p/n/s:{can_toggle}/{can_prev}/{can_next}/{can_seek} dur={duration_ms}ms"
            ));
            last_status_log = status_log;
        }
        *snapshot_cell().lock().unwrap_or_else(|e| e.into_inner()) = snap;
        std::thread::sleep(Duration::from_millis(150));
    }
}

pub fn start() {
    if snapshot_cell().lock().is_ok() {
        // Initialise the cell here; the idempotence flag below guards the worker.
    }
    use std::sync::atomic::{AtomicBool, Ordering};
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("lumen-media".into())
        .spawn(|| {
            std::panic::catch_unwind(worker).err().map(|e| {
                super::log(&format!("island media: worker panicked: {e:?}"));
            });
        });
}
