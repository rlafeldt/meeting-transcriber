use std::io::{BufRead, Write};

use transcriber::config::Config;
use transcriber::mcp::respond;

fn main() -> Result<(), String> {
    let meetings_dir = Config::load()?.meetings_dir;
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let Ok(message) = serde_json::from_str(&line) else { continue };
        if let Some(reply) = respond(&meetings_dir, &message) {
            writeln!(out, "{reply}").and_then(|_| out.flush()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
