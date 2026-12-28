# Concepts

Shared domain vocabulary for this project — entities, named processes, and status concepts with project-specific meaning. Seeded with core domain vocabulary, then accretes as ce-compound and ce-compound-refresh process learnings; direct edits are fine. Glossary only, not a spec or catch-all.

## Transfer Restoration

### Download Session
A durable snapshot of unfinished GUI transfers containing the source identity and destination needed to reconstruct them after a restart or a crash. It is on for new users, and only the first running copy of the app uses it.

### Download Session Record
One persisted transfer identity within a Download Session; newly created records require queue acceptance, completed and cancelled transfers remove their records, and stopped downloads keep theirs with the reason, while a failed source refetch retains a record until a later restore succeeds or the user removes it from the Home screen.

### Restored Download
A reconstructed unfinished transfer that begins paused and obtains resumable progress from its partial output, requiring an explicit resume before transfer work continues. A System Download that was running when the app stopped continues without one.

### System Download
A transfer that the operating system runs for the app in parts, so it goes on while the app is suspended. Only iOS uses them. The app decrypts finished parts into the partial output, in order, whenever it runs.

### Bulk Transfer Control
The Home-screen action that pauses or resumes every visible transfer, derived from their current pause states rather than separately cached UI state.

## Transfer Results

### Transfer Outcome
The single result every accepted transfer ends with: completed, cancelled, failed after its last retry, or unverified.

### Unverified Download
A fully transferred file that does not match the checksum in its MEGA key. It is kept as `<name>.unverified` until a retry produces a copy that matches.

### Stopped Download
A failed or unverified transfer that stays on the Home screen, outside the active session, until the user retries or dismisses it. With saved sessions it also returns after a restart.

### Quota Wait
The time between reaching MEGA's bandwidth limit and trying again. It covers the transfers the limit paused, and transfers the user paused or controls by hand are left out.

## Downloads Page Customization

### Downloads Layout
The persisted set of visibility, density, and graph preferences for the Home screen; every preference defaults to the original Giga Grabber layout, and graphs stay off until the user enables them.

### Layout Preset
A named Downloads Layout (Classic, Minimal, or Dashboard) applied from Settings; presets change which parts are visible but keep the user's graph style, window, height, placement, and colors.

### Transfer Metrics
The rolling one-second history of throughput, request rate, and running transfers behind the live graphs, measured against each transfer's progress when it became visible so restored progress is not counted as new throughput.
