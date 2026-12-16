use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub my_name: String,
    pub other_name: String,
    pub languages: Vec<String>,
    pub meetings_dir: PathBuf,
    pub model: PathBuf,
    pub vad_model: PathBuf,
    pub turn_model: PathBuf,
    pub voice_model: PathBuf,
    pub voices_file: PathBuf,
    pub shortcut: String,
}

impl Default for Config {
    fn default() -> Self {
        let support = home().join("Library/Application Support/Transcriber");
        let models = support.join("models");
        Self {
            my_name: "Me".into(),
            other_name: "Other side".into(),
            languages: vec!["pt".into(), "en".into()],
            meetings_dir: home().join("meetings"),
            model: models.join("ggml-large-v3.bin"),
            vad_model: models.join("ggml-silero-v6.2.0.bin"),
            turn_model: models.join("segmentation-3.0.onnx"),
            voice_model: models.join("wespeaker_en_voxceleb_CAM++.onnx"),
            voices_file: support.join("voices.json"),
            shortcut: "Ctrl+Alt+R".into(),
        }
    }
}

impl Config {
    pub fn path() -> PathBuf {
        match std::env::var_os("TRANSCRIBER_CONFIG") {
            Some(path) => PathBuf::from(path),
            None => home().join(".config/transcriber/config.toml"),
        }
    }

    pub fn load() -> Result<Self, String> {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let mut config: Config =
            toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        config.meetings_dir = expand_home(&config.meetings_dir);
        config.model = expand_home(&config.model);
        config.vad_model = expand_home(&config.vad_model);
        config.turn_model = expand_home(&config.turn_model);
        config.voice_model = expand_home(&config.voice_model);
        config.voices_file = expand_home(&config.voices_file);
        if config.languages.is_empty() {
            config.languages = Self::default().languages;
        }
        Ok(config)
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn expand_home(path: &Path) -> PathBuf {
    match path.strip_prefix("~") {
        Ok(rest) => home().join(rest),
        Err(_) => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults() {
        let config = Config::load_from(Path::new("/nonexistent/transcriber.toml")).unwrap();
        assert_eq!(config.languages, ["pt", "en"]);
        assert!(config.meetings_dir.ends_with("meetings"));
    }

    #[test]
    fn tilde_paths_expand_to_home() {
        let dir = std::env::temp_dir().join(format!("transcriber-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "my_name = \"Ana\"\nmeetings_dir = \"~/calls\"\n").unwrap();
        let config = Config::load_from(&file).unwrap();
        assert_eq!(config.my_name, "Ana");
        assert_eq!(config.meetings_dir, home().join("calls"));
        assert_eq!(config.other_name, "Other side");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
