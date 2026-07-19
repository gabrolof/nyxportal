use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Html,
    Url,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub kind: SourceKind,
    pub path_or_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Mirror,
    Span,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crossfade {
    pub enabled: bool,
    pub seconds: f32,
}

impl Default for Crossfade {
    fn default() -> Self {
        Crossfade { enabled: false, seconds: 2.0 }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "schema_version_default")]
    pub schema_version: u32,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub source: Option<Source>,
    #[serde(default)]
    pub custom_assignments: BTreeMap<String, Source>,
    #[serde(default)]
    pub crossfade: Crossfade,
    #[serde(default)]
    pub run_on_startup: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default = "default_true")]
    pub pause_on_fullscreen: bool,
    #[serde(default)]
    pub recent: Vec<Source>,
}

fn schema_version_default() -> u32 {
    1
}

impl Default for Config {
    fn default() -> Self {
        Config {
            schema_version: 1,
            mode: Mode::default(),
            source: None,
            custom_assignments: BTreeMap::new(),
            crossfade: Crossfade::default(),
            run_on_startup: false,
            start_minimized: false,
            pause_on_fullscreen: true,
            recent: Vec::new(),
        }
    }
}

const MAX_RECENT: usize = 8;

impl Config {
    /// Missing file → defaults. Corrupt file → renamed to `<name>.bad`, defaults returned.
    pub fn load(path: &Path) -> Config {
        Self::load_with_status(path).0
    }

    /// Like `load`, additionally reporting whether the file was corrupt.
    pub fn load_with_status(path: &Path) -> (Config, bool) {
        match std::fs::read_to_string(path) {
            Err(_) => (Config::default(), false),
            Ok(text) => match serde_json::from_str(&text) {
                Ok(cfg) => (cfg, false),
                Err(_) => {
                    let mut bad = path.as_os_str().to_owned();
                    bad.push(".bad");
                    let _ = std::fs::rename(path, PathBuf::from(bad));
                    (Config::default(), true)
                }
            },
        }
    }

    /// Atomic save: write `<name>.tmp`, then rename over the target.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, serde_json::to_string_pretty(self).expect("config serializes"))?;
        std::fs::rename(&tmp, path)
    }

    pub fn push_recent(&mut self, s: Source) {
        self.recent.retain(|r| *r != s);
        self.recent.insert(0, s);
        self.recent.truncate(MAX_RECENT);
    }
}

pub fn config_path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA").expect("APPDATA is set on Windows");
    PathBuf::from(appdata).join("nyxportal").join("config.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nyx-test-{}-{}", name, std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.json")
    }

    fn sample_source(n: u32) -> Source {
        Source { kind: SourceKind::Video, path_or_url: format!("C:\\vids\\{n}.mp4") }
    }

    #[test]
    fn roundtrip_save_load() {
        let path = temp_path("roundtrip");
        let mut cfg = Config::default();
        cfg.mode = Mode::Custom;
        cfg.source = Some(sample_source(1));
        cfg.custom_assignments.insert("MONITOR\\A".into(), sample_source(2));
        cfg.crossfade = Crossfade { enabled: true, seconds: 3.5 };
        cfg.start_minimized = true;
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path), cfg);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let path = temp_path("missing").join("nope.json");
        assert_eq!(Config::load(&path), Config::default());
    }

    #[test]
    fn corrupt_file_gives_defaults_and_bad_backup() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "{ not json !!!").unwrap();
        assert_eq!(Config::load(&path), Config::default());
        let bad = PathBuf::from(format!("{}.bad", path.display()));
        assert!(bad.exists(), "expected {} to exist", bad.display());
        assert!(!path.exists());
    }

    #[test]
    fn push_recent_dedupes_and_caps() {
        let mut cfg = Config::default();
        for n in 0..10 {
            cfg.push_recent(sample_source(n));
        }
        cfg.push_recent(sample_source(5)); // re-push → moves to front, no dup
        assert_eq!(cfg.recent.len(), MAX_RECENT);
        assert_eq!(cfg.recent[0], sample_source(5));
        assert_eq!(cfg.recent.iter().filter(|s| **s == sample_source(5)).count(), 1);
    }

    #[test]
    fn defaults_have_pause_on_fullscreen_enabled() {
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert!(cfg.pause_on_fullscreen);
        assert_eq!(cfg.schema_version, 1);
        assert_eq!(cfg.crossfade.seconds, 2.0);
    }
}
