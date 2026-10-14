# miel

**Keep a human eye on agent-written code.**

A diff review TUI for working with coding agents.

Read what your agent changed, leave GitHub-style comments, send them back, and finish with an explicit Approve. miel never stages or commits for you.

## Install

### Nix

```sh
nix run github:wtnbass/miel                # try it
nix profile install github:wtnbass/miel    # install on PATH
```

As a flake input:

```nix
inputs.miel.url = "github:wtnbass/miel";
nixpkgs.overlays = [ inputs.miel.overlays.default ];  # provides pkgs.miel
```

### From source

```sh
cargo install --git https://github.com/wtnbass/miel
```

## Setup

Teach your agent the review loop once per repository (add `--user` to install it for every repository):

```sh
miel skill claude   # Claude Code
miel skill codex    # Codex
```

## Review

Run `miel` anywhere inside a git repository.

1. miel shows every uncommitted change — HEAD vs working tree, untracked files included.
2. Comment on what needs work (`c`), then submit with `S`. Your agent picks the review up.
3. When it reports back, reload (`r`), resolve what is fixed (`x`), and submit again.
4. Approve with `A` once you are satisfied. Nothing is staged or committed.

Then commit yourself, or ask the agent to.

Approval sticks to the diff you approved: staging the same content keeps it, editing the content clears it.

### Review a branch or a pull request

If your agent commits as it goes, review against a base instead. The agent may then commit, and new commits show up on reload.

```sh
miel main                # everything since the branch left main, uncommitted changes included
miel main...feature      # commits on feature since it left main
miel v1.0..v1.1          # two commits, compared directly
miel --pr 123            # a GitHub pull request (needs gh)
```

`--pr` needs the pull request's commits locally (`gh pr checkout 123` fetches them). While it is checked out, uncommitted changes are included too.

## Keymap

Press `?` in the TUI for the full list.

| Key | Action |
| --- | --- |
| `j` `k` | line |
| `J` `K` | hunk |
| `Ctrl+j` `Ctrl+k` | file |
| `Alt+j` `Alt+k` | comment |
| `Ctrl+d` `Ctrl+u` `Space` | scroll |
| `h` `l` | scroll the diff sideways |
| `gg` `G` | top / bottom |
| `Ctrl+b` | file tree |
| `v` | select lines |
| `c` | comment on the line or selection (on a comment: edit) |
| `C` | comment on the file |
| `x` `d` | resolve / delete comment |
| `O` | comment inbox |
| `a` | stage or unstage the file |
| `z` `Z` | mark viewed / mark all staged files viewed |
| `e` | open the cursor position in `$EDITOR` |
| `r` | reload the diff |
| `m` | latest agent report |
| `S` | submit the review |
| `A` | approve |
| `q` | quit |

Comment input: `Enter` saves, `Ctrl+j` inserts a newline, `Alt+e` continues in `$EDITOR`, `Esc` cancels.

Mouse: wheel scrolls, click moves the cursor, drag selects lines, double-click starts a comment.

## Terminal

- True color (24-bit) for syntax highlighting.
- A terminal supporting the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/) (Ghostty, kitty, WezTerm, foot, …) is recommended — it enables `Ctrl+Enter` in comment input. Everything else works without it.
- On macOS, `Alt+j/k` needs the terminal's "option as alt" setting (e.g. `macos-option-as-alt` in Ghostty).

## Status

Pre-release, under active dogfooding. Design notes and open issues live in [docs/](docs/README.md) (Japanese).
