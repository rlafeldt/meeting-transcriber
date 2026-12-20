pub mod agreement;
pub mod asr;
pub mod capture;
pub mod config;
pub mod conversation;
pub mod language;
pub mod loudspeakers;
pub mod mcp;
pub mod meeting;
pub mod resample;
pub mod segmenter;
pub mod session;
pub mod speakers;
pub mod store;
pub mod timing;
pub mod unthrottled;
pub mod voice;
pub mod voices;
pub mod windows;

pub const SAMPLE_RATE: u32 = 16_000;
pub const RATE: f32 = SAMPLE_RATE as f32;

pub fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    Mic,
    System,
}

impl Track {
    pub const ALL: [Track; 2] = [Track::Mic, Track::System];

    pub fn index(self) -> usize {
        match self {
            Track::Mic => 0,
            Track::System => 1,
        }
    }

    pub fn in_words(self) -> &'static str {
        match self {
            Track::Mic => "your microphone",
            Track::System => "the call",
        }
    }

    pub fn file_tag(self) -> &'static str {
        match self {
            Track::Mic => "mic",
            Track::System => "system",
        }
    }
}
