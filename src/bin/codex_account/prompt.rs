use std::io::Write;

use anyhow::{Result, bail};

pub(super) fn prompt_line(prompt: &str) -> Result<String> {
    let mut stderr = std::io::stderr().lock();
    stderr.write_all(prompt.as_bytes())?;
    stderr.flush()?;
    let mut input = String::new();
    let read = std::io::stdin().read_line(&mut input)?;
    if read == 0 {
        bail!("input closed");
    }
    Ok(input.trim().to_string())
}

pub(super) fn confirm_prompt(prompt: &str) -> Result<bool> {
    let answer = prompt_line(&format!("{prompt} [y/N]: "))?;
    Ok(matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes"))
}
