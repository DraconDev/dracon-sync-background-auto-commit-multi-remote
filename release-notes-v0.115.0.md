# dracon-sync v0.115.0 (2026-12-25)

Invisible git sync daemon for deterministic AI-assisted development.

## Behaviour change

A bare `dracon-sync repos` on a terminal now opens the read-only web console at
`http://127.0.0.1:7717/`. If no console is running, it prints the one-shot
summary instead. Use `dracon-sync repos --tui` for the old terminal monitor
(deprecated). `--table`, `--json`, `--summary` and piped output are unchanged.

## What's Changed

- Quick pushes no longer wait behind slow ones just because a repository has its
  own pre-push hook. The push lane now follows measured push time.
- `origin` and `github` remotes that point at the same repository count as one
  destination, which stops an empty push on every cycle.
- A held merge conflict now names the files involved and the commands to fix it.
- Leftover sync folders whose contents are proven published are reclaimed more
  reliably. Anything not proven is still kept.
- Finished commits are no longer occasionally reported as failed with "No such
  device (os error 19)".
- `dracon-sync repos --no-open` prints the console URL.

See CHANGELOG.md for details.

## Install

```bash
cargo install dracon-sync --version 0.115.0
```

**Full Changelog**: https://github.com/DraconDev/dracon-sync-background-auto-commit-multi-remote/compare/dracon-sync-v0.114.8...dracon-sync-v0.115.0
