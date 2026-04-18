# Legacy Bash/Python layer

`cdx-wrapper` is mid-migration from Bash/Python to Rust. The Rust binaries are
the primary implementations; the scripts under `bin/` are retained only where
Rust parity isn't fully verified yet.

## Parity matrix

| Legacy script       | Rust successor                                 | Status            |
| ------------------- | ---------------------------------------------- | ----------------- |
| `bin/codex-account` | `src/bin/codex-account.rs`                     | Primary in Rust; Bash fallback remains for `clone`, `export`, `import`, `remove`, `logout`, `login`, and generic external passthroughs that are not ported yet. |
| `bin/codex-auth`    | `src/bin/codex-auth.rs`                        | Fully ported.     |
| `bin/codex-session` | `src/bin/codex-session.rs` + `src/session.rs`  | Fully ported.     |
| `bin/cdx-panel`     | `src/bin/cdx-panel.rs`                         | Fully ported.     |
| `bin/droid-account` | `src/bin/droid-account.rs`                     | Fully ported.     |
| `bin/cdx`           | `src/bin/cdx.rs`                               | Fully ported.     |
| `bin/cdxr`          | `src/bin/cdxr.rs`                              | Fully ported.     |

## Removal plan

The legacy scripts will be removed in stages:

1. **Now:** Installer prefers Rust binaries whenever `cargo` is available.
2. **Next release:** Fully-ported scripts (`codex-auth`, `codex-session`,
   `cdx-panel`, `droid-account`, `cdx`, `cdxr`) deleted. Their functionality is
   already 100 % in Rust.
3. **Following release:** `codex-account` remaining legacy-backed paths
   (`clone`, `export`, `import`, `remove`, `logout`, `login`, and generic
   passthroughs) ported to Rust; Bash `codex-account` deleted.
4. **Cleanup release:** `bin/__pycache__/`, any remaining Python helpers, and
   the shell `shell/cdx.zsh` / `shell/ddx.zsh` (already intentionally thin).

No release numbers are committed here — this is an ordering, not a schedule.

## Why keep the fallback at all?

One: archive-management commands touch filesystem layout and per-account
encrypted state; they're low-traffic but high-blast-radius, so we want two
independent implementations to diff against until the Rust port has real-world
coverage.

Two: `login` and generic passthroughs still delegate to the legacy layer until
the remaining CLI parity and compatibility edges are proven in Rust.

Three: the installer gracefully degrades on systems without `cargo`. The Rust
binaries are preferred, but a read-only tarball drop onto a fresh box can still
use the scripts until Rust binaries are built or shipped as release artifacts.
