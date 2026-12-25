---
title: Persist Accepted Transfers and Retain Retryable Restore Records
date: 2026-08-09
category: logic-errors
module: session-persistence
problem_type: logic_error
component: tooling
symptoms:
  - No session file is retained when no current transfer or retryable restore record remains
  - Session restoration skips stale completed files and invalid source nodes
root_cause: missing_workflow_step
resolution_type: code_fix
severity: medium
related_components:
  - app
  - session
  - worker
  - config
tags:
  - session-persistence
  - download-restore
  - graceful-shutdown
  - working-directory
---

# Persist Accepted Transfers and Retain Retryable Restore Records

## Problem

Download-session persistence must save enough provenance to reconstruct unfinished GUI work, while avoiding records for rejected, completed, or cancelled transfers. A failed source refetch initially retains its record for a later restore attempt, unless the user removes it from the Home screen.

## Symptoms

- A session file is intentionally absent when the active-record set is empty.
- A saved record may not restore when its final output file already exists, its source cannot be fetched, or its node metadata no longer matches.

## What Didn't Work

- Treating the settings checkbox as immediate state is incorrect. The runtime shutdown gate changes after the settings save action succeeds.
- Treating a selected download as persistable is incorrect. A record is valid only after `TransferSession::add_downloads` accepts its handle.
- Persisting progress in JSON is unnecessary. Resume progress comes from the partial output file when `Download::restore` reconstructs the download.

## Solution

Maintain `DownloadSessionRecord` entries for accepted GUI downloads, save those records whenever they change, and remove records as transfers become terminal or the session drains. When a source refetch fails during restore, retain its record for a later launch unless the user removes it from the Home screen. Store only source URL, node handle, destination directory, and expected size.

Since 1.5.2, a change to the list marks it as unsaved, and the one-second refresh saves it in the background. One save runs at a time, so an older list never replaces a newer one, and closing waits for it. An empty list removes the file. The app loads the file once at startup and holds a lock beside it, so a second running copy leaves it alone. Without the lock, or when a damaged file cannot be set aside, the window never writes the file and tells the user.

On startup, load the records, refetch their public source nodes, validate the node handle, kind, and expected size, then call `Download::restore`. That constructor pauses valid restored downloads and derives displayed progress from the partial file length.

Since 1.5, records of failed and unverified downloads stay when a session drains and carry the reason in `stopped`. Records that are still being restored, or could not be, are kept apart in `unrestored` and saved with the others, so a session that drains in the meantime does not lose them.

## Why This Works

The session file represents durable transfer identity, not volatile worker state. Accepted handles prevent records for rejected queue entries. Terminal and drained cleanup prevent replaying completed work, while a failed source refetch initially retains a retryable record. Restore verifies the stored handle, file kind, and expected size before reconstructing a download. The partial file remains the source of truth for resumable progress.

Both `config.json` and `download-session.json` are in the data folder from `src/config.rs`. Version 1.5.0 and earlier resolved them from the GUI process working directory. `src/config/migration.rs` imports those files when the data folder has no config yet, and turns relative download folders into full paths.

## Prevention

- Save the settings form before expecting the runtime persistence gate to change.
- Add records only after queue acceptance; remove them on terminal transfer events and drain, and document that retryable restore records stay until the user removes them.
- Restore downloads paused, then require an explicit resume before transfer work begins.
- Cover serialization round trips, missing and corrupt session files, queue acceptance provenance, and paused restored downloads.

## Related Issues

- `src/session/persistence.rs` - JSON session format and atomic replacement.
- `src/app.rs` - record ownership, saving, and restore orchestration.
- `src/worker/mod.rs` - paused restoration and partial-file progress recovery.
- `docs/solutions/best-practices/session-centered-transfer-core-2026-04-18.md` - shared transfer lifecycle ownership.
