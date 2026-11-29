//! Per-clip volumes of the Discord and mic tracks (#7), which can change over
//! the clip (#96).
//!
//! Clips keep their audio untouched in the file; the volumes chosen in the
//! Edit dialog are stored here, keyed by the clip's path, and applied
//! whenever the clip is played or shared. Stored in
//! `%APPDATA%\discord-clip\clip-volumes.txt` so nothing extra shows up in the
//! clips folder. One line per clip: `discord<TAB>mic<TAB>path`.
//!
//! Each track's volume is a level, or a line through keyframes (#96): it goes
//! straight from one keyframe to the next and stays flat before the first
//! and after the last. A track field is `level`, or `level;gain@seconds;…`
//! with keyframes (older versions skip such lines).
//!
//! A clip with one track (stereo or mono) uses the `discord` line for the
//! whole clip.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// A keyframe on a volume line (#96).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Key {
    /// Seconds from the start of the clip.
    pub at: f32,
    /// 1.0 = as recorded.
    pub gain: f32,
}

/// One track's volume over the clip.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// The volume when there are no keyframes (the slider).
    pub level: f32,
    /// Sorted by time. Empty: the volume is `level` throughout.
    pub keys: Vec<Key>,
}

/// Volume of each track of a clip, 1.0 = as recorded.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Volumes {
    pub discord: Line,
    pub mic: Line,
}

/// At most this many keyframes per track.
pub const MAX_KEYS: usize = 64;

impl Default for Line {
    fn default() -> Self {
        Line::flat(1.0)
    }
}

impl Line {
    pub fn flat(level: f32) -> Line {
        Line { level, keys: Vec::new() }
    }

    /// The volume `t` seconds into the clip.
    pub fn at(&self, t: f32) -> f32 {
        let k = &self.keys;
        match k.len() {
            0 => self.level,
            _ if t <= k[0].at => k[0].gain,
            n if t >= k[n - 1].at => k[n - 1].gain,
            _ => {
                // The first keyframe after t (there is one, see above).
                let i = k.partition_point(|key| key.at <= t);
                let (a, b) = (k[i - 1], k[i]);
                let span = b.at - a.at;
                if span <= 0.0 {
                    b.gain
                } else {
                    a.gain + (b.gain - a.gain) * (t - a.at) / span
                }
            }
        }
    }

    /// The same everywhere (no keyframes, or all at one volume)?
    pub fn constant(&self) -> Option<f32> {
        match self.keys.first() {
            None => Some(self.level),
            Some(first) => self.keys.iter().all(|k| (k.gain - first.gain).abs() < 0.005).then_some(first.gain),
        }
    }

    fn is_default(&self) -> bool {
        self.constant().is_some_and(|g| (g - 1.0).abs() < 0.005)
    }

    /// The part between `start` and `end` seconds, starting at 0, sounding
    /// the same: keyframes inside are kept, and the volume at each cut
    /// becomes a keyframe.
    pub fn trimmed(&self, start: f32, end: f32) -> Line {
        if self.keys.is_empty() {
            return self.clone();
        }
        let mut keys = vec![Key { at: 0.0, gain: self.at(start) }];
        keys.extend(self.keys.iter().filter(|k| k.at > start && k.at < end).map(|k| Key { at: k.at - start, gain: k.gain }));
        keys.push(Key { at: (end - start).max(0.0), gain: self.at(end) });
        Line { level: self.level, keys }.simplified()
    }

    /// Drops keyframes that don't change anything: the middle one of three
    /// in a straight line.
    fn simplified(mut self) -> Line {
        let mut i = 1;
        while i + 1 < self.keys.len() {
            let (a, b, c) = (self.keys[i - 1], self.keys[i], self.keys[i + 1]);
            let span = c.at - a.at;
            let expected = if span > 0.0 { a.gain + (c.gain - a.gain) * (b.at - a.at) / span } else { a.gain };
            if (expected - b.gain).abs() < 0.005 {
                self.keys.remove(i);
            } else {
                i += 1;
            }
        }
        self
    }

    fn clamped(mut self) -> Line {
        let c = |v: f32| if v.is_finite() { v.clamp(0.0, Volumes::MAX) } else { 1.0 };
        self.level = c(self.level);
        self.keys.retain(|k| k.at.is_finite());
        for k in &mut self.keys {
            k.gain = c(k.gain);
            k.at = k.at.max(0.0);
        }
        self.keys.sort_by(|a, b| a.at.total_cmp(&b.at));
        self.keys.truncate(MAX_KEYS);
        self
    }

    /// `level` or `level;gain@seconds;…`.
    fn to_field(&self) -> String {
        let mut s = format!("{:.2}", self.level);
        for k in &self.keys {
            s.push_str(&format!(";{:.2}@{:.3}", k.gain, k.at));
        }
        s
    }

    fn from_field(field: &str) -> Option<Line> {
        let mut parts = field.trim().split(';');
        let level = parts.next()?.trim().parse().ok()?;
        let keys = parts
            .map(|p| {
                let (gain, at) = p.split_once('@')?;
                Some(Key { gain: gain.trim().parse().ok()?, at: at.trim().parse().ok()? })
            })
            .collect::<Option<Vec<Key>>>()?;
        Some(Line { level, keys })
    }
}

impl Volumes {
    /// Highest volume (200%).
    pub const MAX: f32 = 2.0;

    /// The same volume throughout, per track.
    #[cfg(test)]
    pub fn flat(discord: f32, mic: f32) -> Volumes {
        Volumes { discord: Line::flat(discord), mic: Line::flat(mic) }
    }

    pub fn is_default(&self) -> bool {
        self.discord.is_default() && self.mic.is_default()
    }

    pub fn track(&self, t: usize) -> &Line {
        if t == 0 {
            &self.discord
        } else {
            &self.mic
        }
    }

    pub fn track_mut(&mut self, t: usize) -> &mut Line {
        if t == 0 {
            &mut self.discord
        } else {
            &mut self.mic
        }
    }

    /// The part between `start` and `end` seconds (see `Line::trimmed`).
    pub fn trimmed(&self, start: f32, end: f32) -> Volumes {
        Volumes { discord: self.discord.trimmed(start, end), mic: self.mic.trimmed(start, end) }
    }

    fn clamped(self) -> Volumes {
        Volumes { discord: self.discord.clamped(), mic: self.mic.clamped() }
    }
}

pub fn store_path() -> PathBuf {
    crate::config::app_dir().join("clip-volumes.txt")
}

/// Windows paths are case-insensitive.
fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// All stored volumes, by `key()` of the clip's path.
pub type Table = HashMap<String, Volumes>;

pub fn load() -> Table {
    load_from(&store_path())
}

/// The volumes of one clip (default if none are stored).
pub fn get(path: &Path) -> Volumes {
    lookup(&load(), path)
}

pub fn lookup(table: &Table, path: &Path) -> Volumes {
    table.get(&key(path)).cloned().unwrap_or_default()
}

pub fn set(path: &Path, v: Volumes) -> Result<()> {
    set_in(&store_path(), path, v)
}

/// The clip was renamed: its volumes follow it.
pub fn rename(from: &Path, to: &Path) -> Result<()> {
    rename_in(&store_path(), from, to)
}

fn load_from(store: &Path) -> Table {
    let Ok(text) = std::fs::read_to_string(store) else { return Table::new() };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let discord = Line::from_field(parts.next()?)?;
            let mic = Line::from_field(parts.next()?)?;
            let path = parts.next()?.trim();
            (!path.is_empty()).then(|| (path.to_lowercase(), Volumes { discord, mic }.clamped()))
        })
        .collect()
}

/// Loads the table, changes it and writes it back. Entries of clips that no
/// longer exist (deleted, moved) are dropped on the way.
fn modify(store: &Path, change: impl FnOnce(&mut Table)) -> Result<()> {
    let mut table = load_from(store);
    change(&mut table);
    table.retain(|path, v| !v.is_default() && Path::new(path).exists());
    let mut entries: Vec<_> = table.into_iter().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let text: String =
        entries.iter().map(|(p, v)| format!("{}\t{}\t{p}\n", v.discord.to_field(), v.mic.to_field())).collect();
    if let Some(dir) = store.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Write a temporary file and move it over, so a crash never leaves half a file.
    let tmp = store.with_extension("tmp");
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, store).with_context(|| format!("saving {}", store.display()))
}

fn set_in(store: &Path, path: &Path, v: Volumes) -> Result<()> {
    modify(store, |t| {
        t.insert(key(path), v.clamped());
    })
}

fn rename_in(store: &Path, from: &Path, to: &Path) -> Result<()> {
    if !load_from(store).contains_key(&key(from)) {
        return Ok(()); // nothing to do (the common case)
    }
    modify(store, |t| {
        if let Some(v) = t.remove(&key(from)) {
            t.insert(key(to), v);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(keys: &[(f32, f32)]) -> Line {
        Line { level: 1.0, keys: keys.iter().map(|&(at, gain)| Key { at, gain }).collect() }
    }

    #[test]
    fn stores_follows_renames_and_prunes() {
        let dir = std::env::temp_dir().join(format!("discord-clip-volumes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("clip-volumes.txt");
        let a = dir.join("discord_clip_20261109_213151.wav");
        let b = dir.join("discord_clip_20261109_213151 Bob.wav");
        let c = dir.join("other.wav");
        for p in [&a, &c] {
            std::fs::write(p, b"x").unwrap();
        }

        assert_eq!(lookup(&load_from(&store), &a), Volumes::default());
        let v = Volumes::flat(0.5, 1.5);
        set_in(&store, &a, v.clone()).unwrap();
        // Case doesn't matter, like Windows.
        let upper = PathBuf::from(a.to_string_lossy().to_uppercase());
        assert_eq!(lookup(&load_from(&store), &upper), v);
        // Out-of-range values are clamped.
        set_in(&store, &c, Volumes::flat(9.0, -1.0)).unwrap();
        assert_eq!(lookup(&load_from(&store), &c), Volumes::flat(2.0, 0.0));

        std::fs::rename(&a, &b).unwrap();
        rename_in(&store, &a, &b).unwrap();
        let t = load_from(&store);
        assert_eq!(lookup(&t, &b), v);
        assert_eq!(lookup(&t, &a), Volumes::default());

        let copy = dir.join("copy.wav");
        std::fs::write(&copy, b"x").unwrap();
        set_in(&store, &copy, v.clone()).unwrap();
        assert_eq!(lookup(&load_from(&store), &copy), v);

        // Back to default removes the entry; deleted clips are dropped on the next write.
        set_in(&store, &copy, Volumes::default()).unwrap();
        std::fs::remove_file(&c).unwrap();
        set_in(&store, &b, v.clone()).unwrap();
        let t = load_from(&store);
        assert_eq!(t.len(), 1, "{t:?}");
        assert_eq!(lookup(&t, &b), v);

        // Keyframes are stored and read back.
        let keyed = Volumes { discord: line(&[(0.5, 0.0), (1.25, 1.5)]), mic: Line::flat(0.75) };
        set_in(&store, &b, keyed.clone()).unwrap();
        assert_eq!(lookup(&load_from(&store), &b), keyed);

        // Junk lines are skipped; old lines (no keyframes) still load.
        std::fs::write(&store, "nonsense\n1.0\tx\tC:\\a.wav\n0.25\t1\tC:\\b.wav\n1;0.5@x\t1\tC:\\c.wav\n").unwrap();
        let t = load_from(&store);
        assert_eq!(t.len(), 1);
        assert_eq!(lookup(&t, Path::new(r"C:\b.wav")), Volumes::flat(0.25, 1.0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn line_goes_through_keyframes() {
        assert_eq!(Line::flat(0.5).at(3.0), 0.5);
        let l = line(&[(1.0, 0.0), (3.0, 2.0)]);
        assert_eq!(l.at(0.0), 0.0, "flat before the first");
        assert_eq!(l.at(2.0), 1.0, "straight between");
        assert_eq!(l.at(9.0), 2.0, "flat after the last");
        assert_eq!(line(&[(1.0, 0.5)]).at(0.0), 0.5, "one keyframe sets it all");
        assert_eq!(line(&[(1.0, 0.4), (2.0, 0.4)]).constant(), Some(0.4));
        assert!(Volumes { discord: line(&[(1.0, 1.0)]), mic: Line::flat(1.0) }.is_default());
        assert!(!Volumes { discord: line(&[(1.0, 1.0), (2.0, 0.0)]), mic: Line::flat(1.0) }.is_default());
    }

    #[test]
    fn trimming_keeps_the_sound() {
        let l = line(&[(1.0, 0.0), (3.0, 2.0), (5.0, 0.0)]);
        let t = l.trimmed(2.0, 4.0);
        // 2 s in was 1.0, 3 s was the 2.0 peak, 4 s was 1.0.
        assert_eq!(t.keys, vec![Key { at: 0.0, gain: 1.0 }, Key { at: 1.0, gain: 2.0 }, Key { at: 2.0, gain: 1.0 }]);
        for s in [0.0, 0.5, 1.0, 1.7, 2.0] {
            assert!((t.at(s) - l.at(s + 2.0)).abs() < 1e-5, "at {s}");
        }
        // Keyframes in a straight line are dropped.
        assert_eq!(l.trimmed(1.5, 2.5).keys.len(), 2);
        assert_eq!(Line::flat(0.3).trimmed(1.0, 2.0), Line::flat(0.3));
    }
}
