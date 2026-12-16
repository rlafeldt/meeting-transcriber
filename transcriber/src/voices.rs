use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::store::write_atomic;
use crate::speakers::{Spoken, average, closest};

const RECOGNISED_AS_A_SAVED_VOICE: f32 = 0.6;
const ENOUGH_TO_LEARN_S: f32 = 5.0;
const MOST_REMEMBERED_S: f32 = 600.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Voice {
    pub name: String,
    pub print: Vec<f32>,
    pub speech_s: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Voices {
    known: Vec<Voice>,
}

impl Voices {
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(|known| Self { known })
                .map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string(&self.known).map_err(|e| e.to_string())?;
        write_atomic(path, &text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn names(&self) -> Vec<String> {
        self.known.iter().map(|v| v.name.clone()).collect()
    }

    pub fn recognise(&self, print: &[f32]) -> Option<&str> {
        closest(print, self.known.iter().map(|v| v.print.as_slice()))
            .filter(|(_, alike)| *alike >= RECOGNISED_AS_A_SAVED_VOICE)
            .map(|(voice, _)| self.known[voice].name.as_str())
    }

    pub fn learn(&mut self, name: &str, print: &[f32], speech_s: f32) {
        if speech_s < ENOUGH_TO_LEARN_S {
            return;
        }
        match self.known.iter_mut().find(|v| v.name == name) {
            Some(voice) => {
                let before = voice.speech_s.min(MOST_REMEMBERED_S);
                let heard = [Spoken { print: &voice.print, speech_s: before }, Spoken { print, speech_s }];
                voice.print = average(heard.iter());
                voice.speech_s = before + speech_s;
            }
            None => self.known.push(Voice { name: name.into(), print: print.to_vec(), speech_s }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::unit;

    #[test]
    fn a_learned_voice_is_recognised_and_a_stranger_is_not() {
        let mut voices = Voices::default();
        voices.learn("Ana", &unit(&[1.0, 0.1]), 20.0);
        voices.learn("Rui", &unit(&[0.1, 1.0]), 20.0);
        assert_eq!(voices.recognise(&unit(&[1.0, 0.3])), Some("Ana"));
        assert_eq!(voices.recognise(&unit(&[-1.0, 0.2])), None);
    }

    #[test]
    fn a_few_words_are_not_enough_to_learn_a_voice() {
        let mut voices = Voices::default();
        voices.learn("Ana", &[1.0, 0.0], 2.0);
        assert!(voices.names().is_empty());
    }

    #[test]
    fn saved_voices_come_back_and_a_damaged_file_is_an_error() {
        let path = std::env::temp_dir().join(format!("transcriber-voices-{}.json", std::process::id()));
        let mut voices = Voices::default();
        voices.learn("Ana", &[1.0, 0.0], 9.0);
        voices.save(&path).unwrap();
        assert_eq!(Voices::load(&path).unwrap().known, voices.known);
        std::fs::write(&path, "{").unwrap();
        assert!(Voices::load(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(Voices::load(&path).unwrap().names().is_empty());
    }
}
