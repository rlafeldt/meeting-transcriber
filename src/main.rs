use meeting_router::{Decision, Filed, Rules, VaultScore, decide, file_into, load_rules, settled_transcripts};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

const USAGE: &str =
    "usage: meeting-router [--dry-run] [--rules <rules.toml>] (<transcript> | --scan <dir> [--scan <dir>]...)";
const SETTLE: Duration = Duration::from_secs(60);

enum Target {
    Transcript(PathBuf),
    Scan(Vec<PathBuf>),
}

struct Args {
    dry_run: bool,
    rules: PathBuf,
    target: Target,
}

struct Outcome {
    message: String,
    copied: bool,
}

fn home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").unwrap_or_default())
}

fn parse_args() -> Result<Args, String> {
    let mut dry_run = false;
    let mut rules = home().join(".config/meeting-router/rules.toml");
    let mut transcript = None;
    let mut scan_dirs = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--rules" => rules = PathBuf::from(args.next().ok_or(USAGE)?),
            "--scan" => scan_dirs.push(PathBuf::from(args.next().ok_or(USAGE)?)),
            _ => transcript = Some(PathBuf::from(arg)),
        }
    }
    let target = match transcript {
        Some(path) => Target::Transcript(path),
        None if scan_dirs.is_empty() => return Err(USAGE.into()),
        None => Target::Scan(scan_dirs),
    };
    Ok(Args { dry_run, rules, target })
}

fn describe(scores: &[VaultScore]) -> String {
    scores.iter().map(|s| format!("{} {}", s.name, s.score)).collect::<Vec<_>>().join(", ")
}

fn append_to_log(line: &str) {
    let path = home().join("Library/Logs/meeting-router.log");
    if let Ok(mut log) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(log, "{line}");
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn route(rules: &Rules, transcript_path: &Path, dry_run: bool) -> Result<Outcome, String> {
    let transcript = fs::read_to_string(transcript_path)
        .map_err(|e| format!("cannot read transcript {}: {e}", transcript_path.display()))?;
    let name = file_name(transcript_path);

    let (vault, scores) = match decide(rules, &transcript) {
        Decision::Unsure { scores } => {
            let message = format!("{name} -> unsure, left in place ({})", describe(&scores));
            return Ok(Outcome { message, copied: false });
        }
        Decision::Route { vault_index, scores } => (&rules.vaults[vault_index], scores),
    };
    let Some(dest) = &vault.dest else {
        let message = format!("{name} -> {} has no destination, left in place ({})", vault.name, describe(&scores));
        return Ok(Outcome { message, copied: false });
    };
    if dry_run {
        let message = format!("{name} -> {} (dry run; {})", vault.name, describe(&scores));
        return Ok(Outcome { message, copied: false });
    }
    match file_into(transcript_path, dest).map_err(|e| format!("cannot file {name} into {}: {e}", dest.display()))? {
        Filed::Copied(target) => Ok(Outcome {
            message: format!("{name} -> {} at {} ({})", vault.name, target.display(), describe(&scores)),
            copied: true,
        }),
        Filed::AlreadyThere(target) => Ok(Outcome {
            message: format!("{name} -> {} already holds {}, not overwritten", vault.name, target.display()),
            copied: false,
        }),
    }
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    let rules = load_rules(&args.rules)?;
    match args.target {
        Target::Transcript(path) => {
            let outcome = route(&rules, &path, args.dry_run)?;
            println!("{}", outcome.message);
            append_to_log(&outcome.message);
            Ok(true)
        }
        Target::Scan(dirs) => {
            let mut transcripts = Vec::new();
            let mut all_routed = true;
            for dir in dirs.iter().filter(|dir| dir.is_dir()) {
                match settled_transcripts(dir, SETTLE, SystemTime::now()) {
                    Ok(found) => transcripts.extend(found),
                    Err(error) => {
                        let problem = format!("cannot scan {}: {error}", dir.display());
                        eprintln!("{problem}");
                        append_to_log(&format!("error: {problem}"));
                        all_routed = false;
                    }
                }
            }
            for path in transcripts {
                match route(&rules, &path, args.dry_run) {
                    Ok(outcome) => {
                        println!("{}", outcome.message);
                        if outcome.copied {
                            append_to_log(&outcome.message);
                        }
                    }
                    Err(problem) => {
                        eprintln!("{problem}");
                        append_to_log(&format!("error: {problem}"));
                        all_routed = false;
                    }
                }
            }
            Ok(all_routed)
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(problem) => {
            eprintln!("{problem}");
            append_to_log(&format!("error: {problem}"));
            ExitCode::FAILURE
        }
    }
}
