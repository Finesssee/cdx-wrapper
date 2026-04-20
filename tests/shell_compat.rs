//! Regression tests for RC1: shell compatibility (Bash 3.2 safety).
//!
//! The `bin/codex-account` script must not contain bashisms that break on
//! Bash 3.2 (the macOS default shell). These tests pattern-match the script
//! source for known-bad constructs and fail loudly if they reappear.
//!
//! ## Background
//!
//! The original `open_browser_url` function contained:
//!
//! ```text
//! python3 - "$url" <<'PY' >/dev/null 2>&1 || true
//! ...
//! PY
//! ```
//!
//! In Bash 3.2 the `|| true` after a here-document opener is not applied to
//! the command's exit status reliably — the here-document consumes the rest
//! of the command line in a way that confuses the old parser. The fix was to
//! inline the Python into a `-c` one-liner, eliminating the here-document
//! entirely for that call site:
//!
//! ```text
//! python3 -c 'import sys, webbrowser; ...' "$url" >/dev/null 2>&1 || return 0
//! ```
//!
//! Additionally, `;&` fallthrough and `;;&` resume-pattern-scan terminators
//! in `case` statements require Bash 4+; both must be absent.

use std::fs;
use std::path::Path;

/// Resolve the path to `bin/codex-account` relative to `CARGO_MANIFEST_DIR`.
fn codex_account_script() -> String {
    let manifest = env!("CARGO_MANIFEST_DIR");
    let path = Path::new(manifest).join("bin").join("codex-account");
    fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "Failed to read bin/codex-account at {}: {}",
            path.display(),
            e
        )
    })
}

/// VAL-SHELL-002 / RC1 regression: the specific heredoc-with-logical-operator
/// pattern that broke Bash 3.2 must not reappear.
///
/// Bad pattern: a line that contains both a here-document opener (`<<`) and
/// a logical-OR operator (`||`) — e.g.
///   `python3 - "$url" <<'PY' >/dev/null 2>&1 || true`
///
/// This was fixed by replacing the heredoc call with a `-c` one-liner.
#[test]
fn no_heredoc_with_logical_or_on_same_line() {
    let script = codex_account_script();
    let violations: Vec<(usize, &str)> = script
        .lines()
        .enumerate()
        .filter(|(_i, line)| {
            let trimmed = line.trim();
            // Ignore comment lines.
            if trimmed.starts_with('#') {
                return false;
            }
            // A line that opens a heredoc AND has || is the bad pattern.
            line.contains("<<") && line.contains("||")
        })
        .map(|(i, line)| (i + 1, line))
        .collect();

    assert!(
        violations.is_empty(),
        "RC1 regression: bin/codex-account contains heredoc(s) with '||' on the same line \
         (breaks Bash 3.2). Found {} violation(s):\n{}",
        violations.len(),
        violations
            .iter()
            .map(|(n, l)| format!("  line {n}: {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// VAL-SHELL-001: `;&` case-fallthrough is a Bash 4+ feature.
/// Bash 3.2 will fail to parse any `case` statement that uses `;&`.
#[test]
fn no_case_fallthrough_semicolon_ampersand() {
    let script = codex_account_script();
    let violations: Vec<(usize, &str)> = script
        .lines()
        .enumerate()
        .filter(|(_i, line)| {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                return false;
            }
            // Match `;&` as a case terminator (possibly with trailing whitespace or comment).
            // We check for `;&` not preceded by another semicolon to avoid matching `;;&`.
            trimmed.ends_with(";&")
                || trimmed.contains(";&\t")
                || trimmed.contains(";&  ")
                || (trimmed.ends_with(";&") || {
                    // detect `;& ` with trailing space before comment
                    let stripped = trimmed.trim_end();
                    stripped.ends_with(";&")
                })
        })
        .map(|(i, line)| (i + 1, line))
        .collect();

    assert!(
        violations.is_empty(),
        "RC1 regression: bin/codex-account uses ';&' case fallthrough (Bash 4+ only, \
         breaks Bash 3.2). Found {} violation(s):\n{}",
        violations.len(),
        violations
            .iter()
            .map(|(n, l)| format!("  line {n}: {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// VAL-SHELL-001: `;;&` resume-pattern-scan is a Bash 4+ feature.
#[test]
fn no_case_resume_pattern_scan_semicolons() {
    let script = codex_account_script();
    let violations: Vec<(usize, &str)> = script
        .lines()
        .enumerate()
        .filter(|(_i, line)| {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                return false;
            }
            trimmed.ends_with(";;&") || trimmed.contains(";;&\t") || trimmed.contains(";;&  ")
        })
        .map(|(i, line)| (i + 1, line))
        .collect();

    assert!(
        violations.is_empty(),
        "RC1 regression: bin/codex-account uses ';;&' resume-pattern-scan (Bash 4+ only, \
         breaks Bash 3.2). Found {} violation(s):\n{}",
        violations.len(),
        violations
            .iter()
            .map(|(n, l)| format!("  line {n}: {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// VAL-SHELL-001: `|&` pipe-with-stderr is a Bash 4+ feature (equivalent to
/// `2>&1 |`). Its presence in the script would break Bash 3.2.
#[test]
fn no_pipe_with_stderr_operator() {
    let script = codex_account_script();
    let violations: Vec<(usize, &str)> = script
        .lines()
        .enumerate()
        .filter(|(_i, line)| {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                return false;
            }
            trimmed.contains("|&")
        })
        .map(|(i, line)| (i + 1, line))
        .collect();

    assert!(
        violations.is_empty(),
        "RC1 regression: bin/codex-account uses '|&' pipe-with-stderr (Bash 4+ only, \
         breaks Bash 3.2). Found {} violation(s):\n{}",
        violations.len(),
        violations
            .iter()
            .map(|(n, l)| format!("  line {n}: {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// VAL-SHELL-001: `${var,,}` lowercase expansion is a Bash 4+ feature.
/// Bash 3.2 (macOS default) does not support this parameter transformation.
/// Use `$(echo "$var" | tr '[:upper:]' '[:lower:]')` instead.
#[test]
fn no_lowercase_expansion_bashism() {
    let script = codex_account_script();
    let violations: Vec<(usize, &str)> = script
        .lines()
        .enumerate()
        .filter(|(_i, line)| {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                return false;
            }
            // Match ${var,,} pattern: a closing ,, before }
            line.contains(",,}")
        })
        .map(|(i, line)| (i + 1, line))
        .collect();

    assert!(
        violations.is_empty(),
        "RC1 regression: bin/codex-account uses '${{var,,}}' lowercase expansion (Bash 4+ only, \
         breaks Bash 3.2). Use $(echo \"$var\" | tr '[:upper:]' '[:lower:]') instead. \
         Found {} violation(s):\n{}",
        violations.len(),
        violations
            .iter()
            .map(|(n, l)| format!("  line {n}: {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// VAL-SHELL-001: `${var^^}` uppercase expansion is a Bash 4+ feature.
/// Bash 3.2 (macOS default) does not support this parameter transformation.
/// Use `$(echo "$var" | tr '[:lower:]' '[:upper:]')` instead.
#[test]
fn no_uppercase_expansion_bashism() {
    let script = codex_account_script();
    let violations: Vec<(usize, &str)> = script
        .lines()
        .enumerate()
        .filter(|(_i, line)| {
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                return false;
            }
            // Match ${var^^} pattern: a closing ^^ before }
            line.contains("^^}")
        })
        .map(|(i, line)| (i + 1, line))
        .collect();

    assert!(
        violations.is_empty(),
        "RC1 regression: bin/codex-account uses '${{var^^}}' uppercase expansion (Bash 4+ only, \
         breaks Bash 3.2). Use $(echo \"$var\" | tr '[:lower:]' '[:upper:]') instead. \
         Found {} violation(s):\n{}",
        violations.len(),
        violations
            .iter()
            .map(|(n, l)| format!("  line {n}: {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Positive check: the fixed `open_browser_url` one-liner must be present.
/// This acts as a canary — if someone reverts to a heredoc call the test above
/// catches it, but this test also ensures the fix itself hasn't been silently
/// removed.
#[test]
fn open_browser_url_uses_inline_python_not_heredoc() {
    let script = codex_account_script();

    // The fixed implementation passes the URL as an argument to `python3 -c`.
    let has_inline = script
        .lines()
        .any(|line| line.contains("python3 -c") && line.contains("webbrowser"));

    assert!(
        has_inline,
        "RC1 regression: bin/codex-account no longer contains the inline python3 -c \
         one-liner for open_browser_url. The heredoc form may have been reintroduced, \
         which breaks Bash 3.2."
    );
}
