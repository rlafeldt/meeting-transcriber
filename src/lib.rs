use serde::Deserialize;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const PER_KEYWORD_CAP: u32 = 5;
const MEMOS_SUBDIR: &str = "memos";

#[derive(Debug, Deserialize)]
pub struct Rules {
    pub min_score: u32,
    pub min_margin: f64,
    #[serde(rename = "vault")]
    pub vaults: Vec<Vault>,
}

#[derive(Debug, Deserialize)]
pub struct Vault {
    pub name: String,
    pub dest: Option<PathBuf>,
    pub keywords: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub struct VaultScore {
    pub name: String,
    pub score: u32,
}

#[derive(Debug, PartialEq)]
pub enum Decision {
    Route { vault_index: usize, scores: Vec<VaultScore> },
    Unsure { scores: Vec<VaultScore> },
}

#[derive(Debug, PartialEq)]
pub enum Filed {
    Copied(PathBuf),
    AlreadyThere(PathBuf),
}

fn fold(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        other => other,
    }
}

pub fn tokens(text: &str) -> Vec<String> {
    let folded: String = text.to_lowercase().chars().map(fold).collect();
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn occurrences(text: &[String], phrase: &[String]) -> u32 {
    if phrase.is_empty() || phrase.len() > text.len() {
        return 0;
    }
    text.windows(phrase.len()).filter(|window| *window == phrase).count() as u32
}

pub fn score(text: &[String], keywords: &[String]) -> u32 {
    keywords
        .iter()
        .map(|keyword| occurrences(text, &tokens(keyword)).min(PER_KEYWORD_CAP))
        .sum()
}

pub fn decide(rules: &Rules, transcript: &str) -> Decision {
    let text = tokens(transcript);
    let scores: Vec<VaultScore> = rules
        .vaults
        .iter()
        .map(|vault| VaultScore { name: vault.name.clone(), score: score(&text, &vault.keywords) })
        .collect();

    let Some((winner, best)) = scores.iter().enumerate().max_by_key(|(_, s)| s.score) else {
        return Decision::Unsure { scores };
    };
    let runner_up = scores
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != winner)
        .map(|(_, s)| s.score)
        .max()
        .unwrap_or(0);

    let clear_winner = f64::from(best.score) >= rules.min_margin * f64::from(runner_up);
    if best.score >= rules.min_score && best.score > runner_up && clear_winner {
        Decision::Route { vault_index: winner, scores }
    } else {
        Decision::Unsure { scores }
    }
}

pub fn file_into(transcript: &Path, dest_dir: &Path) -> io::Result<Filed> {
    let name = transcript
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "transcript path has no file name"))?;
    let target = dest_dir.join(name);
    let content = fs::read(transcript)?;
    match OpenOptions::new().write(true).create_new(true).open(&target) {
        Ok(mut file) => {
            file.write_all(&content)?;
            Ok(Filed::Copied(target))
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(Filed::AlreadyThere(target)),
        Err(error) => Err(error),
    }
}

pub const NAMES_PENDING: &str = "names: pending";
const WAIT_FOR_NAMES: Duration = Duration::from_secs(60 * 60);

pub fn front_matter_and_body(text: &str) -> (&str, &str) {
    text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---\n")).unwrap_or(("", text))
}

fn waits_for_names(transcript: &Path) -> bool {
    let Ok(text) = fs::read_to_string(transcript) else { return false };
    front_matter_and_body(&text).0.lines().any(|line| line == NAMES_PENDING)
}

fn settled_text_in(dir: &Path, settle: Duration, now: SystemTime) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = entry.metadata()?;
        let is_transcript = path.extension().is_some_and(|ext| ext == "md" || ext == "txt");
        let age = now.duration_since(metadata.modified()?).unwrap_or(Duration::ZERO);
        if metadata.is_file() && is_transcript && age >= settle && (age >= WAIT_FOR_NAMES || !waits_for_names(&path)) {
            found.push(path);
        }
    }
    Ok(found)
}

pub fn settled_transcripts(meetings_dir: &Path, settle: Duration, now: SystemTime) -> io::Result<Vec<PathBuf>> {
    let mut found = settled_text_in(meetings_dir, settle, now)?;
    let memos = meetings_dir.join(MEMOS_SUBDIR);
    if memos.is_dir() {
        found.extend(settled_text_in(&memos, settle, now)?);
    }
    found.sort();
    Ok(found)
}

pub fn load_rules(path: &Path) -> Result<Rules, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("cannot read rules {}: {e}", path.display()))?;
    toml::from_str(&raw).map_err(|e| format!("invalid rules {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            min_score: 3,
            min_margin: 2.0,
            vaults: vec![
                Vault {
                    name: "law".into(),
                    dest: None,
                    keywords: vec!["Açaí Norte".into(), "licitação".into()],
                },
                Vault {
                    name: "fitness".into(),
                    dest: None,
                    keywords: vec!["ion".into(), "eletrônica".into()],
                },
            ],
        }
    }

    fn routed_to(decision: &Decision) -> Option<usize> {
        match decision {
            Decision::Route { vault_index, .. } => Some(*vault_index),
            Decision::Unsure { .. } => None,
        }
    }

    #[test]
    fn accents_case_and_spacing_do_not_block_a_match() {
        let text = "Na AÇAÍ NORTE a licitacao saiu. Outra Licitação. E mais uma licitação.";
        assert_eq!(routed_to(&decide(&rules(), text)), Some(0));
    }

    #[test]
    fn short_keyword_does_not_match_inside_a_longer_word() {
        let text = "nations stations motion nations stations motion";
        assert_eq!(score(&tokens(text), &["ion".into()]), 0);
    }

    #[test]
    fn passing_mention_stays_unsure() {
        let text = "Depois eu apliquei isso na Açaí Norte. Mas a conversa era sobre outra coisa.";
        assert_eq!(routed_to(&decide(&rules(), text)), None);
    }

    #[test]
    fn near_tie_between_vaults_stays_unsure() {
        let text = "licitação licitação licitação ion ion eletrônica";
        assert_eq!(routed_to(&decide(&rules(), text)), None);
    }

    #[test]
    fn one_repeated_word_cannot_carry_a_transcript_alone() {
        let text = "ion ".repeat(40);
        assert_eq!(score(&tokens(&text), &["ion".into()]), PER_KEYWORD_CAP);
    }

    #[test]
    fn filing_never_overwrites_what_the_vault_already_holds() {
        let root = std::env::temp_dir().join(format!("meeting-router-test-{}", std::process::id()));
        let inbox = root.join("inbox");
        let vault = root.join("vault");
        fs::create_dir_all(&inbox).unwrap();
        fs::create_dir_all(&vault).unwrap();
        let transcript = inbox.join("2026-01-01-call.md");
        fs::write(&transcript, "new text").unwrap();

        assert_eq!(file_into(&transcript, &vault).unwrap(), Filed::Copied(vault.join("2026-01-01-call.md")));
        fs::write(&transcript, "edited later").unwrap();
        assert_eq!(file_into(&transcript, &vault).unwrap(), Filed::AlreadyThere(vault.join("2026-01-01-call.md")));
        assert_eq!(fs::read_to_string(vault.join("2026-01-01-call.md")).unwrap(), "new text");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn vault_without_destination_still_competes_for_the_transcript() {
        let rules: Rules = toml::from_str(
            r#"
            min_score = 1
            min_margin = 2.0

            [[vault]]
            name = "keep-out"
            keywords = ["ion"]

            [[vault]]
            name = "filed"
            dest = "/nonexistent/filed"
            keywords = ["eletrônica"]
            "#,
        )
        .unwrap();

        assert_eq!(rules.vaults[0].dest, None);
        assert_eq!(routed_to(&decide(&rules, "ion ion ion eletrônica")), Some(0));
    }

    #[test]
    fn scan_takes_settled_transcripts_from_meetings_and_memos_only() {
        let root = std::env::temp_dir().join(format!("meeting-router-scan-{}", std::process::id()));
        fs::create_dir_all(root.join("memos")).unwrap();
        fs::create_dir_all(root.join("other")).unwrap();
        for name in ["a.md", "audio.mov", "memos/b.md", "other/c.md", "plain.txt"] {
            fs::write(root.join(name), "x").unwrap();
        }
        let settle = Duration::from_secs(60);
        let just_written = SystemTime::now();
        let later = just_written + Duration::from_secs(120);

        assert_eq!(settled_transcripts(&root, settle, just_written).unwrap(), Vec::<PathBuf>::new());
        assert_eq!(
            settled_transcripts(&root, settle, later).unwrap(),
            vec![root.join("a.md"), root.join("memos/b.md"), root.join("plain.txt")]
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_call_whose_speakers_are_still_unnamed_is_filed_after_an_hour() {
        let root = std::env::temp_dir().join(format!("meeting-router-names-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("call.md"), format!("---\ntitle: Call\n{NAMES_PENDING}\n---\n\n[00:00] Person 1: Oi.\n")).unwrap();
        fs::write(root.join("talk.md"), format!("---\ntitle: Call\n---\n\n{NAMES_PENDING}\n")).unwrap();
        let settle = Duration::from_secs(60);
        let after = |minutes: u64| {
            settled_transcripts(&root, settle, SystemTime::now() + Duration::from_secs(minutes * 60)).unwrap()
        };

        assert_eq!(after(5), vec![root.join("talk.md")]);
        assert_eq!(after(61), vec![root.join("call.md"), root.join("talk.md")]);

        fs::remove_dir_all(&root).unwrap();
    }
}
