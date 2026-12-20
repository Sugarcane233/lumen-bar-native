// Synchronised lyric lookup for the music island.
//
// Metadata comes from GSMTC, which has no lyric field of its own. A small
// background worker matches the track against public NetEase / QQ Music lyric
// catalogs, turns their LRC into timeline entries and keeps successful results
// in a local cache. Network I/O never runs on the UI or media-control threads.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

const CACHE_VERSION: u32 = 1;
const CACHE_LIMIT: usize = 512 * 1024;
const USER_AGENT: PCWSTR = w!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 LumenBar/0.1");

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LyricLine {
    pub start_ms: i64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LyricDoc {
    pub source: String,
    pub synced: bool,
    pub instrumental: bool,
    #[serde(default)]
    pub lines: Vec<LyricLine>,
    #[serde(default)]
    pub plain: Vec<String>,
    #[serde(default)]
    pub matched: String,
}

impl LyricDoc {
    /// Index of the last line whose start is at or before `position_ms`.
    pub fn index_at(&self, position_ms: i64) -> Option<usize> {
        if self.lines.is_empty() {
            return None;
        }
        match self.lines.partition_point(|line| line.start_ms <= position_ms) {
            0 => None,
            n => Some(n - 1),
        }
    }
}

#[derive(Clone)]
pub enum LyricState {
    Loading,
    Ready(Arc<LyricDoc>),
    Missing,
}

/// Single-line text for the bar's top-left lyric slot. Synced lyrics follow
/// playback timestamps; untimed lyrics advance in proportion to the track.
pub fn slot_text(state: &LyricState, position_ms: i64, duration_ms: i64) -> String {
    match state {
        LyricState::Loading => return "歌词加载中…".to_owned(),
        LyricState::Missing => return "暂无歌词".to_owned(),
        LyricState::Ready(doc) => {
            if doc.instrumental {
                return "♪ 纯音乐".to_owned();
            }
            if doc.synced && !doc.lines.is_empty() {
                match doc.index_at(position_ms.max(0)) {
                    Some(i) => {
                        if let Some(line) = doc.lines[..=i].iter().rev().find(|line| !line.text.trim().is_empty()) {
                            return line.text.trim().to_owned();
                        }
                        return "♪ 间奏".to_owned();
                    }
                    None if doc.lines.iter().any(|line| !line.text.trim().is_empty()) => return "♪ 前奏".to_owned(),
                    None => {}
                }
            }
            if !doc.plain.is_empty() {
                let frac = if duration_ms > 0 {
                    (position_ms.max(0) as f32 / duration_ms as f32).clamp(0.0, 0.9999)
                } else {
                    0.0
                };
                let idx = ((frac * doc.plain.len() as f32) as usize).min(doc.plain.len() - 1);
                if let Some(line) = doc.plain[idx..].iter().chain(doc.plain[..idx].iter().rev()).find(|line| !line.trim().is_empty()) {
                    return line.trim().to_owned();
                }
            }
            "暂无歌词".to_owned()
        }
    }
}

#[derive(Clone)]
struct Query {
    key: String,
    title: String,
    artist: String,
    _album: String,
    duration_ms: i64,
}

#[derive(Clone, Debug)]
struct Candidate {
    id: String,
    title: String,
    artists: Vec<String>,
    duration_ms: i64,
}

#[derive(Serialize, Deserialize)]
struct DiskEntry {
    version: u32,
    key: String,
    title: String,
    artist: String,
    doc: LyricDoc,
}

static CACHE: OnceLock<Mutex<HashMap<String, LyricState>>> = OnceLock::new();
static PENDING: OnceLock<Mutex<Option<Query>>> = OnceLock::new();
static WORKER_STARTED: AtomicBool = AtomicBool::new(false);
static REVISION: AtomicU64 = AtomicU64::new(1);

fn cache_cell() -> &'static Mutex<HashMap<String, LyricState>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending_cell() -> &'static Mutex<Option<Query>> {
    PENDING.get_or_init(|| Mutex::new(None))
}

/// Stable in-session identity for a track. Punctuation/case differences from
/// different players should reuse the same result.
pub fn track_key(title: &str, artist: &str) -> String {
    let t = normalized(title);
    let a = normalized(artist);
    if t.is_empty() { return String::new(); }
    format!("{t}\u{1f}{a}")
}

/// Revision counter for the UI: when this changes, a lookup or a freshly
/// fetched document is waiting to be picked up.
pub fn revision() -> u64 {
    REVISION.load(Ordering::Acquire)
}

pub fn status(key: &str) -> LyricState {
    cache_cell()
        .lock()
        .ok()
        .and_then(|map| map.get(key).cloned())
        .unwrap_or(LyricState::Missing)
}

/// Ask for lyrics for the current track. Repeated calls for the same track are
/// cheap. A failed lookup is not sticky, so playing a song again retries.
pub fn request(title: &str, artist: &str, album: &str, duration_ms: i64) -> (String, LyricState) {
    let key = track_key(title, artist);
    if key.is_empty() {
        return (key, LyricState::Missing);
    }
    {
        let mut map = cache_cell().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = map.get(&key) {
            if !matches!(existing, LyricState::Missing) {
                return (key.clone(), existing.clone());
            }
        }
        map.insert(key.clone(), LyricState::Loading);
    }
    {
        let mut pending = pending_cell().lock().unwrap_or_else(|e| e.into_inner());
        *pending = Some(Query {
            key: key.clone(),
            title: title.trim().to_string(),
            artist: artist.trim().to_string(),
            _album: album.trim().to_string(),
            duration_ms: duration_ms.max(0),
        });
    }
    REVISION.fetch_add(1, Ordering::AcqRel);
    ensure_worker();
    (key, LyricState::Loading)
}

fn ensure_worker() {
    if WORKER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("lumen-lyrics".into())
        .spawn(|| {
            loop {
                let query = pending_cell().lock().ok().and_then(|mut q| q.take());
                let Some(query) = query else {
                    std::thread::sleep(Duration::from_millis(70));
                    continue;
                };
                let entry = if let Some(doc) = load_disk(&query.key) {
                    crate::log(&format!(
                        "lyrics: disk hit key={:?} source={} lines={}",
                        query.key, doc.source, doc.lines.len()
                    ));
                    LyricState::Ready(Arc::new(doc))
                } else {
                    match fetch_online(&query) {
                        Some(doc) => {
                            save_disk(&query, &doc);
                            crate::log(&format!(
                                "lyrics: ready source={} matched={:?} synced={} lines={} translated={} plain={} instrumental={}",
                                doc.source,
                                doc.matched,
                                doc.synced,
                                doc.lines.len(),
                                doc.lines.iter().filter(|l| l.translation.is_some()).count(),
                                doc.plain.len(),
                                doc.instrumental
                            ));
                            LyricState::Ready(Arc::new(doc))
                        }
                        None => {
                            crate::log(&format!(
                                "lyrics: no match title={:?} artist={:?} duration={}ms",
                                query.title, query.artist, query.duration_ms
                            ));
                            LyricState::Missing
                        }
                    }
                };
                cache_cell()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(query.key.clone(), entry);
                REVISION.fetch_add(1, Ordering::AcqRel);
                // Leave a tiny quiet gap between tracks: skipping rapidly must
                // never turn into a burst of catalog searches.
                std::thread::sleep(Duration::from_millis(180));
            }
        });
    if spawned.is_err() {
        WORKER_STARTED.store(false, Ordering::Release);
    }
}

// ───────────────────────── Local cache ─────────────────────────

fn cache_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("LumenBar").join("lyrics")
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^ (bytes.len() as u64).rotate_left(23)
}

fn cache_path(key: &str) -> PathBuf {
    cache_dir().join(format!("{:016x}.json", fnv1a(key.as_bytes())))
}

fn load_disk(key: &str) -> Option<LyricDoc> {
    let bytes = std::fs::read(cache_path(key)).ok()?;
    if bytes.len() > CACHE_LIMIT * 2 { return None; }
    let entry: DiskEntry = serde_json::from_slice(&bytes).ok()?;
    if entry.version != CACHE_VERSION || entry.key != key { return None; }
    let has_lyrics = !entry.doc.lines.is_empty() || !entry.doc.plain.is_empty() || entry.doc.instrumental;
    has_lyrics.then_some(entry.doc)
}

fn save_disk(query: &Query, doc: &LyricDoc) {
    let dir = cache_dir();
    let entry = DiskEntry {
        version: CACHE_VERSION,
        key: query.key.clone(),
        title: query.title.clone(),
        artist: query.artist.clone(),
        doc: doc.clone(),
    };
    let Ok(bytes) = serde_json::to_vec(&entry) else { return };
    if bytes.len() > CACHE_LIMIT { return; }
    if std::fs::create_dir_all(&dir).is_err() { return; }
    let _ = std::fs::write(dir.join(format!("{:016x}.json", fnv1a(query.key.as_bytes()))), bytes);
}

// ───────────────────────── WinHTTP ─────────────────────────

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn http_get(url: &str, referer: &str) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("https://").ok_or_else(|| "only https is supported".to_string())?;
    let slash = rest.find('/').ok_or_else(|| "URL has no path".to_string())?;
    let (host, path) = rest.split_at(slash);
    let whost = wide(host);
    let wpath = wide(path);
    let headers: Vec<u16> = format!(
        "Accept: application/json, text/plain, */*\r\nAccept-Language: zh-CN,zh;q=0.9,en;q=0.6\r\nReferer: {referer}\r\n"
    )
    .encode_utf16()
    .collect();
    unsafe {
        let session = WinHttpOpen(USER_AGENT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() {
            return Err(format!("WinHttpOpen: {}", windows::core::Error::from_thread()));
        }
        let session = Handle(session);
        let _ = WinHttpSetTimeouts(session.0, 3000, 3200, 3500, 4500);
        let conn = Handle(WinHttpConnect(session.0, PCWSTR(whost.as_ptr()), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if conn.0.is_null() {
            return Err(format!("WinHttpConnect: {}", windows::core::Error::from_thread()));
        }
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            w!("GET"),
            PCWSTR(wpath.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return Err(format!("WinHttpOpenRequest: {}", windows::core::Error::from_thread()));
        }
        WinHttpSendRequest(req.0, Some(&headers), None, 0, 0, 0).map_err(|e| format!("WinHttpSendRequest: {e:?}"))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|e| format!("WinHttpReceiveResponse: {e:?}"))?;
        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders: {e:?}"))?;
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}"));
        }
        let mut body = Vec::new();
        loop {
            let mut available: u32 = 0;
            WinHttpQueryDataAvailable(req.0, &mut available).map_err(|e| format!("WinHttpQueryDataAvailable: {e:?}"))?;
            if available == 0 { break; }
            let take = available.min(64 * 1024) as usize;
            let start = body.len();
            body.resize(start + take, 0);
            let mut read: u32 = 0;
            WinHttpReadData(req.0, body[start..].as_mut_ptr() as *mut c_void, take as u32, &mut read)
                .map_err(|e| format!("WinHttpReadData: {e:?}"))?;
            body.truncate(start + read as usize);
            if read == 0 { break; }
            if body.len() > CACHE_LIMIT * 2 {
                return Err("response too large".into());
            }
        }
        Ok(body)
    }
}

fn get_json(url: &str, referer: &str, label: &str) -> Option<Value> {
    match http_get(url, referer) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => Some(v),
            Err(e) => {
                crate::log(&format!("lyrics: {label} invalid JSON: {e}"));
                None
            }
        },
        Err(e) => {
            crate::log(&format!("lyrics: {label} request failed: {e}"));
            None
        }
    }
}

fn encode_query(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

// ───────────────────────── Metadata matching ─────────────────────────

fn normalized(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Remove a trailing version note for matching only. Players often report
/// "Title (Explicit)" or "Title - Remastered" where the catalog has the base title.
fn base_title(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let trimmed = out.trim().trim_end_matches(['-', '–', '—', ' ']);
    if trimmed.is_empty() { s.to_string() } else { trimmed.to_string() }
}

fn bigram_score(a: &[char], b: &[char]) -> f32 {
    if a.is_empty() || b.is_empty() { return 0.0; }
    if a == b { return 1.0; }
    if a.len() == 1 || b.len() == 1 {
        return if a.iter().any(|c| b.contains(c)) { 0.85 } else { 0.0 };
    }
    let mut left = HashMap::<(char, char), u16>::new();
    for w in a.windows(2) { *left.entry((w[0], w[1])).or_insert(0) += 1; }
    let mut common = 0i32;
    for w in b.windows(2) {
        if let Some(n) = left.get_mut(&(w[0], w[1])) {
            if *n > 0 { *n -= 1; common += 1; }
        }
    }
    2.0 * common as f32 / ((a.len() + b.len() - 2) as f32)
}

fn title_score(query: &str, candidate: &str) -> f32 {
    let pairs = [
        (normalized(query), normalized(candidate)),
        (normalized(&base_title(query)), normalized(&base_title(candidate))),
    ];
    let mut best = 0.0f32;
    for (q, c) in pairs {
        if q.is_empty() || c.is_empty() { continue; }
        if q == c { return 1.0; }
        let qc: Vec<char> = q.chars().collect();
        let cc: Vec<char> = c.chars().collect();
        let mut score = bigram_score(&qc, &cc);
        if q.contains(&c) || c.contains(&q) {
            let ratio = qc.len().min(cc.len()) as f32 / qc.len().max(cc.len()) as f32;
            score = score.max(0.78 + 0.20 * ratio);
        }
        best = best.max(score);
    }
    best
}

fn split_artists(s: &str) -> Vec<String> {
    s.split(['/', ',', '，', '、', ';', '；', '&', '＆'])
        .flat_map(|part| part.split(" feat. ").flat_map(|p| p.split(" ft. ")))
        .map(normalized)
        .filter(|s| !s.is_empty())
        .collect()
}

fn artist_score(query: &str, candidate: &[String]) -> f32 {
    let qs = split_artists(query);
    let cs: Vec<String> = candidate.iter().flat_map(|a| split_artists(a)).collect();
    if qs.is_empty() || cs.is_empty() { return 0.5; }
    let mut sum = 0.0;
    for q in &qs {
        let mut best = 0.0f32;
        for c in &cs {
            if q == c { best = 1.0; break; }
            if c.contains(q) || q.contains(c) {
                best = best.max(0.8 + 0.2 * q.chars().count().min(c.chars().count()) as f32 / q.chars().count().max(c.chars().count()) as f32);
            } else {
                best = best.max(bigram_score(&q.chars().collect::<Vec<_>>(), &c.chars().collect::<Vec<_>>()) * 0.78);
            }
        }
        sum += best;
    }
    let recall = sum / qs.len() as f32;
    // Coverage of the advertised artist explains the main performer; a small
    // precision term makes an exact artist list beat a medley/feature credit
    // when both happen to contain the performer being played.
    let covered = cs.iter().filter(|c| {
        qs.iter().any(|q| {
            q == *c || c.as_str().contains(q.as_str()) || q.as_str().contains(c.as_str())
                || bigram_score(&q.chars().collect::<Vec<_>>(), &c.chars().collect::<Vec<_>>()) >= 0.72
        })
    }).count();
    let precision = covered as f32 / cs.len() as f32;
    recall * (0.76 + 0.24 * precision)
}

fn score_candidate(query: &Query, candidate: &Candidate) -> Option<f32> {
    let title = title_score(&query.title, &candidate.title);
    if title < 0.70 { return None; }
    let artist = artist_score(&query.artist, &candidate.artists);
    if !query.artist.is_empty() && artist < 0.34 { return None; }
    let mut duration = 0.5;
    if query.duration_ms > 0 && candidate.duration_ms > 0 {
        let diff = (query.duration_ms - candidate.duration_ms).abs();
        duration = if diff <= 1800 {
            1.0 - 0.22 * (diff as f32 / 1800.0)
        } else if diff <= 5000 { 0.72 } else if diff <= 12000 { 0.25 } else { -0.5 };
    }
    Some(title * 100.0 + artist * 52.0 + duration * 24.0)
}

fn pick_best(query: &Query, candidates: Vec<Candidate>) -> Option<Candidate> {
    let mut best: Option<(f32, Candidate)> = None;
    for candidate in candidates {
        if let Some(score) = score_candidate(query, &candidate) {
            if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, candidate));
            }
        }
    }
    let (score, best) = best?;
    // Exact title + plausible artist lands around 150; this threshold keeps
    // unrelated songs with a shared word out while allowing live/remaster variants.
    if score < 110.0 { None } else { Some(best) }
}

fn candidate_queries(query: &Query) -> Vec<String> {
    let mut out = Vec::new();
    let title = query.title.trim();
    if !title.is_empty() && !query.artist.is_empty() {
        out.push(format!("{title} {}", query.artist));
    }
    let single = title.split(" - ").next().unwrap_or(title).trim();
    let single_artist = query.artist.split(['/', ',', '，', '、', '&']).next().unwrap_or("").trim();
    if !title.is_empty() && !single_artist.is_empty() {
        let wider = format!("{title} {single_artist}");
        if !out.contains(&wider) { out.push(wider); }
    }
    if !single.is_empty() {
        let plain = single.to_string();
        if !out.contains(&plain) { out.push(plain); }
    }
    out
}

// ───────────────────────── Catalogs ─────────────────────────

fn fetch_netease(query: &Query) -> Option<LyricDoc> {
    let referer = "https://music.163.com/";
    let mut last: Option<(f32, Candidate)> = None;
    for q in candidate_queries(query).into_iter().take(2) {
        let url = format!(
            "https://music.163.com/api/search/get/web?type=1&limit=10&offset=0&s={}",
            encode_query(&q)
        );
        let Some(v) = get_json(&url, referer, "netease search") else { continue };
        let Some(songs) = v.pointer("/result/songs").and_then(Value::as_array) else { continue };
        let candidates: Vec<Candidate> = songs.iter().filter_map(|s| {
            let id = s.get("id").and_then(Value::as_u64)?.to_string();
            let title = s.get("name").and_then(Value::as_str)?.to_string();
            let artists = s.get("artists").and_then(Value::as_array).map(|a| {
                a.iter().filter_map(|x| x.get("name").and_then(Value::as_str).map(str::to_string)).collect()
            }).unwrap_or_default();
            let duration_ms = s.get("duration").and_then(Value::as_i64).unwrap_or(0);
            Some(Candidate { id, title, artists, duration_ms })
        }).collect();
        let Some(candidate) = pick_best(query, candidates) else { continue };
        let score = score_candidate(query, &candidate).unwrap_or(0.0);
        if last.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
            last = Some((score, candidate.clone()));
            if score >= 148.0 { break; }
        }
    }
    let (score, candidate) = last?;
    let url = format!(
        "https://music.163.com/api/song/lyric?id={}&lv=-1&kv=-1&tv=-1&rv=-1",
        encode_query(&candidate.id)
    );
    let v = get_json(&url, referer, "netease lyric")?;
    if v.get("code").and_then(Value::as_i64).is_some_and(|c| c != 200) { return None; }
    let lrc = v.pointer("/lrc/lyric").and_then(Value::as_str).unwrap_or("");
    let trans = v.pointer("/tlyric/lyric").and_then(Value::as_str).unwrap_or("");
    let matched = format!("{} — {}", candidate.title, candidate.artists.join(" / "));
    let doc = build_doc(lrc, trans, "网易云音乐", &matched)?;
    crate::log(&format!("lyrics: netease picked score={score:.1} id={} match={matched:?}", candidate.id));
    Some(doc)
}

fn fetch_qq(query: &Query) -> Option<LyricDoc> {
    let referer = "https://y.qq.com/";
    let mut best: Option<(f32, Candidate)> = None;
    for q in candidate_queries(query).into_iter().take(2) {
        let url = format!(
            "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?w={}&format=json&p=1&n=10&cr=1&new_json=1",
            encode_query(&q)
        );
        let Some(v) = get_json(&url, referer, "qq search") else { continue };
        let Some(songs) = v.pointer("/data/song/list").and_then(Value::as_array) else { continue };
        let candidates: Vec<Candidate> = songs.iter().filter_map(|s| {
            let id = s.get("mid").or_else(|| s.get("songmid")).and_then(Value::as_str)?.to_string();
            let title = s.get("name").or_else(|| s.get("title")).and_then(Value::as_str)?.to_string();
            let artists = s.get("singer").and_then(Value::as_array).map(|a| {
                a.iter().filter_map(|x| x.get("name").and_then(Value::as_str).map(str::to_string)).collect()
            }).unwrap_or_default();
            let duration_ms = s.get("interval").and_then(Value::as_i64).unwrap_or(0) * 1000;
            Some(Candidate { id, title, artists, duration_ms })
        }).collect();
        if let Some(candidate) = pick_best(query, candidates) {
            let score = score_candidate(query, &candidate).unwrap_or(0.0);
            if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
                best = Some((score, candidate));
                if score >= 148.0 { break; }
            }
        }
    }
    let (score, candidate) = best?;
    let url = format!(
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={}&format=json&nobase64=1&g_tk=5381",
        encode_query(&candidate.id)
    );
    let v = get_json(&url, referer, "qq lyric")?;
    if v.get("retcode").and_then(Value::as_i64).is_some_and(|c| c != 0) { return None; }
    let lrc = v.get("lyric").and_then(Value::as_str).unwrap_or("");
    let trans = v.get("trans").and_then(Value::as_str).unwrap_or("");
    let matched = format!("{} — {}", candidate.title, candidate.artists.join(" / "));
    let doc = build_doc(lrc, trans, "QQ 音乐", &matched)?;
    crate::log(&format!("lyrics: qq picked score={score:.1} mid={} match={matched:?}", candidate.id));
    Some(doc)
}

fn fetch_online(query: &Query) -> Option<LyricDoc> {
    if let Some(doc) = fetch_netease(query) { return Some(doc); }
    fetch_qq(query)
}

// ───────────────────────── LRC parsing ─────────────────────────

fn parse_timestamp(tag: &str) -> Option<i64> {
    let (minutes, rest) = tag.split_once(':')?;
    if minutes.is_empty() || !minutes.chars().all(|c| c.is_ascii_digit()) { return None; }
    let minutes: i64 = minutes.parse().ok()?;
    let seconds: f64 = rest.trim().replace(',', ".").parse().ok()?;
    if !seconds.is_finite() || seconds < 0.0 || seconds >= 60.0 { return None; }
    Some(minutes * 60_000 + (seconds * 1000.0).round() as i64)
}

fn parse_offset_ms(raw: &str) -> i64 {
    for line in raw.lines() {
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        if let Some(rest) = trimmed.strip_prefix("[offset:") {
            if let Some(value) = rest.split(']').next().and_then(|n| n.trim().parse::<i64>().ok()) {
                return value.clamp(-30_000, 30_000);
            }
        }
    }
    0
}

fn parse_lrc_tags(raw: &str) -> Vec<(i64, String)> {
    let offset = parse_offset_ms(raw);
    let mut out: Vec<(i64, String)> = Vec::new();
    for line in raw.lines() {
        let mut rest = line.trim_start_matches('\u{feff}').trim_start();
        let mut stamps = Vec::new();
        while let Some(after) = rest.strip_prefix('[') {
            let Some(end) = after.find(']') else { break };
            let tag = &after[..end];
            if let Some(ms) = parse_timestamp(tag) {
                stamps.push(ms);
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
        if stamps.is_empty() { continue; }
        let text = rest.trim();
        if text.is_empty() { continue; }
        for ms in stamps {
            out.push(((ms + offset).max(0), text.to_string()));
        }
    }
    out.sort_by_key(|(ms, _)| *ms);
    let mut merged: Vec<(i64, String)> = Vec::new();
    for (ms, raw_text) in out {
        let text = clean_text(&raw_text);
        if text.is_empty() || is_credit(&text) { continue; }
        if let Some((last_ms, last_text)) = merged.last_mut() {
            if *last_ms == ms {
                if !last_text.contains(&text) {
                    last_text.push_str("  ");
                    last_text.push_str(&text);
                }
                continue;
            }
        }
        merged.push((ms, text));
    }
    merged
}

fn clean_text(s: &str) -> String {
    decode_entities(s).split_whitespace().collect::<Vec<_>>().join(" ").trim().to_string()
}

fn is_credit(text: &str) -> bool {
    let t = text.trim();
    let lower = t.to_lowercase();
    if (lower.starts_with('[') && lower.ends_with(']')) || (lower.starts_with('【') && lower.ends_with('】')) {
        let inner = lower.trim_matches(|c| matches!(c, '[' | ']' | '【' | '】')).trim();
        let head = inner.split([':', '：']).next().unwrap_or("").trim();
        let head_norm = normalized(head);
        const SECTIONS: &[&str] = &[
            "intro", "verse", "chorus", "prechorus", "postchorus", "bridge", "hook", "outro",
            "interlude", "instrumental", "break", "breakdown", "solo", "skit", "refrain", "spoken",
            "adlib", "choir", "guitar", "piano", "drum", "bass", "间奏", "主歌", "副歌", "前奏",
            "尾奏", "桥段", "间奏曲",
        ];
        if SECTIONS.iter().any(|s| head_norm == *s || head_norm.starts_with(s)) {
            return true;
        }
    }
    if let Some(pos) = t.find([':', '：']) {
        let role = normalized(&t[..pos]);
        const ROLES: &[&str] = &[
            "作词", "作曲", "编曲", "词", "曲", "词曲", "制作人", "监制", "混音", "母带", "录音",
            "和声", "出品", "发行", "企划", "统筹", "宣传", "封面", "设计", "配唱", "吉他", "贝斯",
            "鼓", "弦乐", "钢琴", "人声", "合成器", "演唱", "原唱", "翻唱", "授权", "版权",
            "lyricsby", "lyricist", "composedby", "composer", "musicby", "writtenby", "wordsby",
            "arrangedby", "arranger", "arrangement", "producedby", "producer", "coproducer",
            "executiveproducer", "mixedby", "mixer", "mixingengineer", "masteredby", "mastering",
            "masteringengineer", "recordedby", "recordingengineer", "vocalsby", "singer", "vocals",
            "guitarby", "bassby", "drumby", "keyboardby", "performedby", "musicvideo", "videodirector",
        ];
        if ROLES.contains(&role.as_str()) || ROLES.iter().any(|r| r.chars().count() >= 4 && role.ends_with(r)) {
            return true;
        }
    }
    false
}

fn parse_plain(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in raw.lines() {
        let t = line.trim_start_matches('\u{feff}').trim();
        if t.is_empty() || (t.starts_with('[') && t.ends_with(']')) { continue; }
        let clean = clean_text(t);
        if clean.is_empty() || is_credit(&clean) { continue; }
        if out.last().is_some_and(|prev| prev == &clean) { continue; }
        out.push(clean);
        if out.len() >= 80 { break; }
    }
    out
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') { return s.to_string(); }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let Some(semi) = tail.find(';') else { out.push_str(tail); return out; };
        let entity = &tail[1..semi];
        let decoded: Option<String> = match entity {
            "amp" => Some("&".into()), "lt" => Some("<".into()), "gt" => Some(">".into()),
            "quot" => Some("\"".into()), "apos" => Some("'".into()), "nbsp" => Some(" ".into()),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32).map(|c| c.to_string())
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string())
            }
            _ => None,
        };
        if let Some(d) = decoded {
            out.push_str(&d);
            rest = &tail[semi + 1..];
        } else {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

fn is_instrumental(raw_lower: &str) -> bool {
    ["纯音乐", "instrumental music", "instrumental track", "此歌曲为没有填词的纯音乐", "暂无歌词"]
        .iter().any(|needle| raw_lower.contains(needle))
}

/// Build a display document from an LRC original and its optional translation.
/// Returns None when there is neither timed text, plain text nor an explicit
/// instrumental marker.
fn build_doc(lrc: &str, translated: &str, source: &str, matched: &str) -> Option<LyricDoc> {
    let decoded_lrc = decode_entities(lrc);
    let lrc_lower = decoded_lrc.to_lowercase();
    if is_instrumental(&lrc_lower) {
        return Some(LyricDoc {
            source: source.to_string(), synced: true, instrumental: true,
            lines: Vec::new(), plain: Vec::new(), matched: matched.to_string(),
        });
    }
    let tags = parse_lrc_tags(&decoded_lrc);
    let mut lines: Vec<LyricLine> = Vec::with_capacity(tags.len());
    if !tags.is_empty() {
        let tr_tags = parse_lrc_tags(&decode_entities(translated));
        for (ms, text) in tags {
            let mut translation = None;
            if let Some((_, tr)) = tr_tags.iter()
                .filter(|(t, _)| (t - ms).abs() <= 140)
                .min_by_key(|(t, _)| (t - ms).abs())
            {
                let tr = tr.trim();
                if !tr.is_empty() && !tr.eq_ignore_ascii_case(&text) {
                    translation = Some(tr.to_string());
                }
            }
            lines.push(LyricLine { start_ms: ms, text, translation });
        }
        return Some(LyricDoc {
            source: source.to_string(), synced: true, instrumental: false,
            lines, plain: Vec::new(), matched: matched.to_string(),
        });
    }
    let plain = parse_plain(&decoded_lrc);
    if plain.is_empty() { return None; }
    Some(LyricDoc {
        source: source.to_string(), synced: false, instrumental: false,
        lines: Vec::new(), plain, matched: matched.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timed_lines_translation_credits_and_offset() {
        let lrc = "[ar:Artist]\n[offset:100]\n[00:01.20]作词 : Somebody\n[00:02.50][00:04.00]Dancing &amp; dreaming\n[00:03.000]\n[00:06.1]Second line\n";
        let tr = "[00:02.500]跳舞与做梦\n[00:06.100]第二句\n";
        let doc = build_doc(lrc, tr, "test", "track").unwrap();
        assert!(doc.synced);
        assert_eq!(doc.lines.len(), 3);
        assert_eq!(doc.lines[0].start_ms, 2600);
        assert_eq!(doc.lines[0].text, "Dancing & dreaming");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("跳舞与做梦"));
        assert_eq!(doc.lines[1].start_ms, 4100);
        assert_eq!(doc.lines[2].text, "Second line");
        assert_eq!(doc.index_at(2599), None);
        assert_eq!(doc.index_at(2600), Some(0));
        assert_eq!(doc.index_at(100_000), Some(2));
    }

    #[test]
    fn handles_plain_lyrics_and_instrumental_marker() {
        let plain = build_doc("First line\nSecond line\nFirst line", "", "test", "x").unwrap();
        assert!(!plain.synced);
        assert_eq!(plain.plain, vec!["First line", "Second line", "First line"]);
        let music = build_doc("[00:00.00]纯音乐，请欣赏\n", "", "test", "x").unwrap();
        assert!(music.instrumental);
        assert!(music.lines.is_empty());
        assert!(build_doc("[ti:Only metadata]\n", "", "test", "x").is_none());
    }

    #[test]
    fn title_artist_duration_pick_the_real_recording() {
        let q = Query { key: String::new(), title: "Like Him".into(), artist: "Tyler, The Creator".into(), _album: String::new(), duration_ms: 278_000 };
        let right = Candidate { id: "1".into(), title: "Like Him".into(), artists: vec!["Tyler, The Creator".into()], duration_ms: 278_047 };
        let cover = Candidate { id: "2".into(), title: "Like Him".into(), artists: vec!["Some Cover Band".into()], duration_ms: 180_000 };
        let remix = Candidate { id: "3".into(), title: "Like Him".into(), artists: vec!["Tyler, The Creator / Lola Young".into()], duration_ms: 279_000 };
        assert!(score_candidate(&q, &cover).is_none());
        assert!(score_candidate(&q, &right).unwrap() > score_candidate(&q, &remix).unwrap());
        let picked = pick_best(&q, vec![cover, remix.clone(), right]).unwrap();
        assert_eq!(picked.id, "1");
    }

    #[test]
    fn unicode_query_encoding_is_utf8_percent_encoded() {
        assert_eq!(encode_query("陈奕迅 富士山下"), "%E9%99%88%E5%A5%95%E8%BF%85%20%E5%AF%8C%E5%A3%AB%E5%B1%B1%E4%B8%8B");
        assert_eq!(encode_query("Like Him"), "Like%20Him");
    }

    #[test]
    fn top_left_slot_follows_the_sung_line() {
        let doc = build_doc("[00:01.00]第一句\n[00:03.00]\n[00:05.00] 第三句 \n", "", "test", "x").unwrap();
        let ready = LyricState::Ready(Arc::new(doc));
        assert_eq!(slot_text(&ready, 500, 8_000), "♪ 前奏");
        assert_eq!(slot_text(&ready, 1_000, 8_000), "第一句");
        assert_eq!(slot_text(&ready, 4_000, 8_000), "第一句");
        assert_eq!(slot_text(&ready, 5_000, 8_000), "第三句");
        assert_eq!(slot_text(&ready, 9_000, 8_000), "第三句");
        assert_eq!(slot_text(&ready, 2_000, 0), "第一句");
        assert_eq!(slot_text(&LyricState::Loading, 0, 0), "歌词加载中…");
        assert_eq!(slot_text(&LyricState::Missing, 0, 0), "暂无歌词");
    }

    #[test]
    fn top_left_slot_handles_plain_and_instrumental_tracks() {
        let plain = LyricState::Ready(Arc::new(build_doc("One\n\nTwo\nThree\nFour", "", "test", "x").unwrap()));
        assert_eq!(slot_text(&plain, 0, 4_000), "One");
        assert_eq!(slot_text(&plain, 2_000, 4_000), "Three");
        assert_eq!(slot_text(&plain, 3_999, 4_000), "Four");
        assert_eq!(slot_text(&plain, -100, 0), "One");
        let inst = LyricState::Ready(Arc::new(build_doc("[00:00.00]纯音乐，请欣赏\n", "", "test", "x").unwrap()));
        assert_eq!(slot_text(&inst, 2_000, 4_000), "♪ 纯音乐");
    }
}
