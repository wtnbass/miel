---
name: miel
description: Coordinate the miel human review loop for code changes. Use this skill whenever the user mentions miel, asks you to wait for or address a miel review, says they submitted or approved a review, or wants an agent to remain available while they review changes in another pane.
---

# Miel review loop

Use miel's commands as the protocol boundary. Do not edit miel's XDG state, event files, review history, temporary cursor, or done marker directly.

1. Run `miel wait` and wait for the Markdown event on stdout.
2. Read the `miel-event` field in the frontmatter.
3. Handle the event:
   - `review`: address every applicable comment, run proportionate verification, then run `miel done`. During this review response, do not stage or commit changes. Return to step 1 after `miel done`.
   - `approved`: end the review loop. Do not stage or commit automatically; follow a later explicit user instruction if they want git operations.
   - `cancelled`: end the review loop because HEAD changed. Do not treat cancellation as approval.

If another review arrived while you were working, `miel done` reports `next event available`; run `miel wait` again immediately. Otherwise it reports `waiting for next event`, and `miel wait` blocks until the human submits, approves, or changes HEAD.

Use `miel review` only as a read-only fallback when blocking `miel wait` is unavailable. Never run `miel done` unless a `review` event is active and its requested changes and verification are complete.
