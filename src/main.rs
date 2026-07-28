mod app;
mod comment_inbox;
mod event;
mod file_tree;
mod git;
mod highlight;
mod review;
mod runtime;
mod skill;
mod state;
mod theme;
mod ui;

use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use notify::{RecursiveMode, Watcher};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self as terminal_event, DisableMouseCapture, EnableMouseCapture, Event,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::supports_keyboard_enhancement;

use app::App;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<CliCommand>,
}

#[derive(Subcommand)]
enum CliCommand {
    /// Print the latest submitted review.
    Review,
    /// Complete the active review event.
    Done {
        /// Report the changes made and verification performed.
        #[arg(long)]
        message: Option<String>,
        /// Wait for the next event after completing this review.
        #[arg(long)]
        wait: bool,
    },
    /// Wait for the next unfinished event.
    Wait {
        /// Stop waiting after this many seconds.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
    },
    /// Install a miel review-loop skill.
    Skill {
        #[arg(value_enum)]
        target: SkillTarget,
        /// Install into the user-level agent configuration.
        #[arg(long)]
        user: bool,
        /// Replace an existing skill with different content.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum SkillTarget {
    Claude,
    Codex,
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // TUI 初期化前に読むことで、リポジトリ外などのエラーを画面を汚さず表示する
    let repo = git::open()?;
    let runtime = runtime::Runtime::discover(&repo)?;
    if let Some(command) = cli.command {
        return run_command(command, &runtime, &repo);
    }
    let workdir = repo
        .workdir()
        .ok_or_else(|| anyhow::anyhow!("bare repository"))?;
    let migrated = runtime.migrate_legacy(workdir)?;
    let files = git::collect_diff(&repo)?;
    let store = state::Store::load(&runtime)?;
    let mut terminal = ratatui::init();
    let kitty_protocol = enable_keyboard_enhancement();
    let _ = execute!(io::stdout(), EnableMouseCapture);
    let mut app = App::new(kitty_protocol, repo, runtime, files, store);
    if migrated {
        app.status_message = Some("moved .miel state to XDG state directory".into());
    }

    // fs watch は起動できなくても、手動リロードだけで動作を続ける。
    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })
    .ok();
    if let Some(watcher) = watcher.as_mut() {
        let _ = watcher.watch(app.workdir(), RecursiveMode::Recursive);
    }

    let result = run(&mut terminal, &mut app, &rx);
    let _ = execute!(io::stdout(), DisableMouseCapture);
    if kitty_protocol {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    ratatui::restore();
    Ok(result?)
}

// kitty keyboard protocol がないと Ctrl+j がレガシー入力で LF となり、
// Enter と区別できない。
fn enable_keyboard_enhancement() -> bool {
    if !supports_keyboard_enhancement().unwrap_or(false) {
        return false;
    }
    execute!(
        io::stdout(),
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
    .is_ok()
}

fn run(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    watch_rx: &mpsc::Receiver<notify::Result<notify::Event>>,
) -> io::Result<()> {
    while !app.should_quit {
        terminal.draw(|frame| ui::draw(frame, app))?;

        if let Some((editor, path, line)) = app.pending_editor.take() {
            suspend_for_editor(terminal, app, &editor, &path, line)?;
            continue;
        }

        // キー入力と fs イベントの両方を待つため、ブロックせずポーリングする
        if terminal_event::poll(Duration::from_millis(200))? {
            match terminal_event::read()? {
                Event::Key(key) => app.handle_key(key),
                Event::Mouse(mouse) => app.handle_mouse(mouse),
                Event::Resize(width, height) => {
                    app.resize(width, height.saturating_sub(1));
                }
                _ => {}
            }
        }
        let mut paths = Vec::new();
        while let Ok(Ok(event)) = watch_rx.try_recv() {
            if fs_event_may_change_worktree(&event) {
                paths.extend(event.paths);
            }
        }
        if !paths.is_empty() {
            app.handle_fs_change(&paths);
        }
        app.poll_agent_done();
    }
    Ok(())
}

// notify の Access event は読み取りや open/close を表す。
// reload 自体が発生させるため、working tree 変更の通知には使わない。
fn fs_event_may_change_worktree(event: &notify::Event) -> bool {
    !matches!(event.kind, notify::EventKind::Access(_))
}

fn run_command(
    command: CliCommand,
    runtime: &runtime::Runtime,
    repo: &git2::Repository,
) -> anyhow::Result<()> {
    match command {
        CliCommand::Review => print!("{}", runtime.read_review()?),
        CliCommand::Done { message, wait } => {
            if wait {
                print!(
                    "{}",
                    runtime.complete_active_review_and_wait(message.as_deref(), None)?
                )
            } else {
                println!("{}", runtime.complete_active_review(message.as_deref())?)
            }
        }
        CliCommand::Wait { timeout } => {
            print!(
                "{}",
                runtime.wait_for_event(timeout.map(Duration::from_secs))?
            );
        }
        CliCommand::Skill {
            target,
            user,
            force,
        } => {
            let target = match target {
                SkillTarget::Claude => skill::SkillTarget::Claude,
                SkillTarget::Codex => skill::SkillTarget::Codex,
            };
            let scope = if user {
                skill::SkillScope::User
            } else {
                skill::SkillScope::Project
            };
            let path = skill::install(repo, target, scope, force)?;
            println!("{}", path.display());
        }
    }
    Ok(())
}

// TUI を一時停止してエディタを開き、戻ってきたらリロードする
fn suspend_for_editor(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    editor: &str,
    path: &Path,
    line: u32,
) -> io::Result<()> {
    let kitty = app.kitty_protocol;
    let _ = execute!(io::stdout(), DisableMouseCapture);
    if kitty {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    ratatui::restore();

    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or_default();
    let status = Command::new(program)
        .args(parts)
        .arg(format!("+{line}"))
        .arg(path)
        .status();

    *terminal = ratatui::init();
    if kitty {
        enable_keyboard_enhancement();
    }
    let _ = execute!(io::stdout(), EnableMouseCapture);
    match status {
        Ok(_) => app.reload(),
        Err(err) => app.status_message = Some(format!("editor failed: {err}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind};
    use notify::{Event, EventKind};

    use super::{Cli, CliCommand, SkillTarget, fs_event_may_change_worktree};

    #[test]
    fn fs_watcher_ignores_non_mutating_access() {
        let event = Event::new(EventKind::Access(AccessKind::Read));
        assert!(!fs_event_may_change_worktree(&event));
    }

    #[test]
    fn fs_watcher_keeps_events_that_may_change_diff() {
        for kind in [
            EventKind::Any,
            EventKind::Create(CreateKind::Any),
            EventKind::Modify(ModifyKind::Any),
            EventKind::Remove(RemoveKind::Any),
        ] {
            assert!(fs_event_may_change_worktree(&Event::new(kind)));
        }
    }

    #[test]
    fn clap_parses_done_message_and_wait_in_either_order() {
        for args in [
            vec![
                "miel",
                "done",
                "--message",
                "Fixed #1; cargo test passed.",
                "--wait",
            ],
            vec![
                "miel",
                "done",
                "--wait",
                "--message",
                "Fixed #1; cargo test passed.",
            ],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(matches!(
                cli.command,
                Some(CliCommand::Done {
                    message: Some(ref message),
                    wait: true,
                }) if message == "Fixed #1; cargo test passed."
            ));
        }
    }

    #[test]
    fn clap_rejects_invalid_done_arguments() {
        assert!(Cli::try_parse_from(["miel", "done", "--message"]).is_err());
        assert!(Cli::try_parse_from(["miel", "done", "--message", "--wait"]).is_err());
        assert!(Cli::try_parse_from(["miel", "done", "--unknown"]).is_err());
    }

    #[test]
    fn clap_parses_wait_timeout_and_skill_flags() {
        let cli = Cli::try_parse_from(["miel", "wait", "--timeout", "30"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(CliCommand::Wait { timeout: Some(30) })
        ));

        let cli = Cli::try_parse_from(["miel", "skill", "codex", "--user", "--force"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(CliCommand::Skill {
                target: SkillTarget::Codex,
                user: true,
                force: true,
            })
        ));
    }
}
