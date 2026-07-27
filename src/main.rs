mod app;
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

use notify::{RecursiveMode, Watcher};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self as terminal_event, DisableMouseCapture, EnableMouseCapture, Event,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::supports_keyboard_enhancement;

use app::App;

fn main() -> anyhow::Result<()> {
    // TUI 初期化前に読むことで、リポジトリ外などのエラーを画面を汚さず表示する
    let repo = git::open()?;
    let runtime = runtime::Runtime::discover(&repo)?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        return run_command(&args, &runtime, &repo);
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
    args: &[String],
    runtime: &runtime::Runtime,
    repo: &git2::Repository,
) -> anyhow::Result<()> {
    match args {
        [command] if command == "review" => print!("{}", runtime.read_review()?),
        [command] if command == "done" => println!("{}", runtime.complete_active_review()?),
        [command, flag] if command == "done" && flag == "--wait" => {
            print!("{}", runtime.complete_active_review_and_wait(None)?)
        }
        [command] if command == "wait" => print!("{}", runtime.wait_for_event(None)?),
        [command, flag, seconds] if command == "wait" && flag == "--timeout" => {
            let seconds: u64 = seconds
                .parse()
                .map_err(|_| anyhow::anyhow!("timeout must be an integer number of seconds"))?;
            print!(
                "{}",
                runtime.wait_for_event(Some(Duration::from_secs(seconds)))?
            );
        }
        [command, target, flags @ ..] if command == "skill" => {
            let mut scope = skill::SkillScope::Project;
            let mut force = false;
            for flag in flags {
                match flag.as_str() {
                    "--user" => scope = skill::SkillScope::User,
                    "--force" => force = true,
                    _ => {
                        anyhow::bail!("unknown flag {flag:?} for skill; expected --user or --force")
                    }
                }
            }
            let path = skill::install(repo, skill::SkillTarget::parse(target)?, scope, force)?;
            println!("{}", path.display());
        }
        [flag] if flag == "-h" || flag == "--help" => {
            println!(
                "miel [review | done [--wait] | wait [--timeout SECONDS] | skill claude|codex [--user] [--force]]"
            );
        }
        _ => anyhow::bail!(
            "usage: miel [review | done [--wait] | wait [--timeout SECONDS] | skill claude|codex [--user] [--force]]"
        ),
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
    use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind};
    use notify::{Event, EventKind};

    use super::fs_event_may_change_worktree;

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
}
