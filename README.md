# miel

**Keep a human eye on agent-written code.**

A diff review TUI for working with coding agents.

Review uncommitted changes, leave GitHub-style comments, and hand them back to your agent as Markdown events. Finish the review with an explicit Approve that does not stage or commit anything.

The name *miel* comes from the Japanese word *mieru* (見える), meaning “to be visible” or “to be seen.” It reflects the idea behind the tool: coding agents can write the code, but their changes should remain visible to—and reviewed by—a human before they are committed.

## How it works

miel bets on one opinionated workflow: **the agent does not stage or commit while addressing a review. After approval, the human decides who performs git operations.**

```
agent edits the working tree (no commits)
  ↓
miel shows all uncommitted changes (HEAD vs working tree + untracked)
  ↓
reviewed files → optionally toggle stage (a) or mark viewed (z / Z)
problem spots → comment (c) → submit (S)
  ↓
agent runs `miel wait` and receives the next review (or `miel review` to print the latest)
  ↓
agent edits → `miel done --wait` → miel notifies you → reload (r)
  → addressed comments become outdated → resolve (x) → submit again → …
  ↓
human approves the current diff (A) — review loop complete, no commit
  ↓
human commits, or explicitly asks the agent to commit
```

miel stores approval as a hash of the current uncommitted diff. Staging the same content does not change that hash; editing the content invalidates approval. Comments, rounds, and review history remain until HEAD changes. Existing `.miel/` state is migrated on first launch.

## Install

### Nix

```sh
nix run github:wtnbass/miel
```

Install `miel` on `PATH` for repeated agent use:

```sh
nix profile install github:wtnbass/miel
```

As a flake input with an overlay:

```nix
inputs.miel.url = "github:wtnbass/miel";

# then either
nixpkgs.overlays = [ inputs.miel.overlays.default ];  # provides pkgs.miel
# or reference directly
inputs.miel.packages.${system}.default
```

### From source

```sh
cargo install --git https://github.com/wtnbass/miel
```

## Usage

Run `miel` anywhere inside a git repository to open the TUI. Agent-facing commands are:

| Command | Action |
| --- | --- |
| `miel review` | print the latest submitted review |
| `miel wait` | return the latest unfinished event, or wait for the next event (`--timeout SECONDS` is optional) |
| `miel done [--message MESSAGE]` | complete the active review event, optionally reporting changes and verification |
| `miel done [--message MESSAGE] --wait` | complete the active review event and wait for the next event |
| `miel skill claude [--user] [--force]` | generate `.claude/skills/miel/SKILL.md` (or `~/.claude/skills/miel/SKILL.md` with `--user`) |
| `miel skill codex [--user] [--force]` | generate `.codex/skills/miel/SKILL.md` (or `~/.codex/skills/miel/SKILL.md` with `--user`) |

`miel wait` emits Markdown with a `miel-event` frontmatter field:

- `review`: address the comments, verify the changes, then run `miel done --wait`.
- `approved`: end the loop. Git operations require a later explicit instruction.
- `cancelled`: end the loop because HEAD changed before approval.

Generated review headings, status markers, history notes, and instructions are in English.
Comment bodies are preserved in the language entered by the reviewer.
Each comment heading includes a stable `{#comment-N}` identifier. Agents can cite these identifiers in `miel done --message`, for example `miel done --message "Fixed comment #3; cargo test passed." --wait`.

The mailbox is latest-wins. A review submitted before `miel wait` is returned immediately, and multiple unclaimed reviews collapse to the newest cumulative review. An active review is redelivered until `miel done` or `miel done --wait` completes it. Only one agent may wait in a repository at a time.

## Keymap

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | next / previous line |
| `J` / `K`, `Shift+↓/↑` | next / previous hunk |
| `Ctrl+j` / `Ctrl+k` | next / previous file |
| `Alt+j` / `Alt+k` | next / previous comment |
| `Ctrl+d` / `Ctrl+u` | half page down / up (cursor keeps its screen position) |
| `Space` | page down |
| `h` / `l`, `←` / `→` | scroll diff text left / right |
| `Ctrl+b` | show or hide the file tree sidebar |
| `Ctrl+w h` / `Ctrl+w l` | focus the file tree / diff pane |
| `a` | toggle the current file staged / unstaged |
| `z` | mark current file viewed or unviewed |
| `Z` | mark all fully staged files viewed |
| `gg` / `G` | top / bottom |
| `v` | start line selection |
| `c` / `Enter` | comment on line / selection (on a comment: edit) |
| `C` | file-level comment |
| `x` | resolve / unresolve comment |
| `d` | delete comment |
| `e` | open cursor position in `$EDITOR` |
| `Alt+e` | edit the active comment input in `$EDITOR` |
| `r` | reload diff |
| `S` | submit review and wake `miel wait` |
| `A` | approve current changes without committing |
| `O` | open the active comment inbox |
| `m` | show the latest agent completion report |
| `q` | quit (comments are saved; restart to resume) |
| `?` | help |

In comment input: `Enter` saves; `Ctrl+j` inserts a newline; arrow keys or `Ctrl+b` / `Ctrl+f` move the cursor; `Home` / `End` or `Ctrl+a` / `Ctrl+e` move within a logical line; `Ctrl+h`, `Backspace`, and `Delete` remove characters; `Alt+e` continues editing in `$VISUAL` or `$EDITOR`; and `Esc` cancels.
`Ctrl+Enter` also inserts a newline when the terminal path supports the kitty keyboard protocol; otherwise it is indistinguishable from `Enter`.
Text returned from an external editor remains unsaved in the TUI until `Enter` is pressed.

Mouse: wheel to scroll, click to move the cursor, click anywhere on a file header to toggle viewed, drag to select lines, double-click to start a comment.

In the file tree, use `j` / `k` to move without changing the diff, `h` / `l` to collapse or expand directories, and `Enter` or `l` on a file to open it in the diff pane. Clicking directories toggles them; clicking a file opens it.

The comment inbox groups all draft, open, and outdated comments by file. Comments whose files are no longer in the diff appear in a separate section with their original snippets. Use `j` / `k` to move, `Enter` to jump to an attached diff comment, `c` to edit, `x` to resolve, `d` to delete, and `O` or `Esc` to return to the diff.

Syntax highlighting covers common programming, markup, configuration, and infrastructure languages, including TypeScript/TSX, TOML, Dockerfile, Nix, Terraform, Vue, Svelte, Kotlin, Swift, Dart, and the languages bundled with syntect. Extensionless names such as `Dockerfile` and `Makefile` are detected directly.

## Files

miel keeps each canonical repository path in a distinct directory under `$XDG_STATE_HOME/miel/` (or `~/.local/state/miel/`):

```
<repository-name>-<path-hash>/
  state.json          # comments, viewed files, round, session, generation, HEAD, and approval hash
  review.md           # latest submitted review, exposed by `miel review`
  review.1.md, …      # older rounds (higher number = older)
  event.md            # latest review, approved, or cancelled event payload
  event.ready.json    # event metadata and payload hash
  backups/
    generation-N/     # unapproved state and review history preserved on HEAD change
```

Agent-writable state lives under the system temporary directory: `agent.json` stores the active/completed cursor, `waiter.lock` enforces the single-agent rule, and `agent.done` contains the latest completion report as JSON. The report includes its generation, session, round, and optional message. The file is removed on reload or the next event; the running TUI retains the latest report in memory so it remains available with `m` after reload.

## Terminal requirements

- A terminal supporting the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/) (Ghostty, kitty, WezTerm, foot, …) is recommended — required for `Ctrl+Enter`. Everything else works without it.
- On macOS, `Alt+j/k` needs the terminal's "option as alt" setting (e.g. `macos-option-as-alt` in Ghostty).
- True color (24-bit) support for syntax highlighting.

## Status

Pre-release, under active dogfooding. See the [current design](docs/design.md), [architecture decisions](docs/adr/README.md), and [open issues](docs/ISSUE.md) (Japanese).
