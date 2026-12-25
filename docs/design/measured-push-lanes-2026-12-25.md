# Measured push lanes and after-push gates (2026-12-25)

## Problem

On 2026-12-24 four repositories waited behind `browser-extensions-shared`,
whose pre-push hook ran product gates inside `git push` for 2.5-7 minutes at a
time. The fleet has two publication slots and one heavyweight lane, and any
repository with its own pre-push hook was classified heavyweight, so quick
pushes from `dracon-platform`, `doomtap`, `deathrun` and `capture-anime-girls`
could not use the free second slot.

## Changes

1. **Gates run after the push** (in `browser-extensions-shared`,
   `scripts/git-hooks/deferred-gates.mjs`). Those gates were already advisory by
   the 2026-11-05 operator decision. The secret scan still blocks. If the
   after-push worker cannot be launched, gates run inline as before.
2. **Lanes follow measured time** (`src/git/push_resources.rs`,
   `short_publication`). Execution time, not queueing, is recorded per
   repository. Any of the last 3 samples over 60 s means heavyweight; 3 quick
   samples mean short, up to 25 commits ahead. With less evidence the old rule
   applies (ordinary Warden hook and at most 5 ahead). Quick failures and quick
   cancellations are not evidence. Samples are in memory only, so a restart
   starts from the old rule.

The two-slot total, the single heavyweight lane and the memory-headroom check
for overlapping pushes are unchanged.

## Trade-offs

- A failure to run the gates at all used to refuse the push. It is now retried
  once, then reported in `deferred/status.json` and by notification.
- Broken commits can reach the remote before their gates finish. Advisory gates
  already allowed that.

## Rollback

- Gates: `git config dracon.deferPushGates false` in the extension repository.
- Daemon: reinstall `dracon-sync.before` from the
  `*-measured-push-lanes` directory in `~/.local/state/dracon-sync/deployments/`
  with `scripts/install-qualified-daemon.py`.
