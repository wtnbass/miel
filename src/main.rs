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
mod target;
mod theme;
mod ui;
mod util;

use std::io;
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

use app::{App, EditorRequest};

#[derive(Parser)]
#[command(version, about, args_conflicts_with_subcommands = true)]
struct Cli {
    /// Terminal palette. `auto` queries the terminal background (OSC 11) and
    /// falls back to `dark` if it cannot be detected.
    #[arg(long, value_enum, default_value_t = ThemeChoice::Auto, env = "MIEL_THEME")]
    theme: ThemeChoice,
    /// Review `<rev>` (from its merge base with HEAD to the working tree),
    /// `<a>..<b>`, or `<a>...<b>` instead of the uncommitted changes.
    #[arg(value_name = "RANGE", conflicts_with = "pr")]
    range: Option<String>,
    /// Review a GitHub pull request (requires `gh`).
    #[arg(long, value_name = "NUMBER")]
    pr: Option<u64>,
    #[command(subcommand)]
    command: Option<CliCommand>,
}

#[derive(Clone, Copy, ValueEnum)]
enum ThemeChoice {
    Auto,
    Dark,
    Light,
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
    let target = match (cli.range.as_deref(), cli.pr) {
        (Some(range), _) => target::ReviewTarget::parse(range)?,
        (None, Some(number)) => target::ReviewTarget::pull_request(&repo, number)?,
        (None, None) => target::ReviewTarget::uncommitted(),
    };
    let files = git::collect_diff(&repo, &git::resolve(&repo, &target.diff)?)?;
    let store = state::Store::load(&runtime, target.session_scope(&repo).as_deref())?;
    // OSC 11 応答に raw stdin を握るため ratatui::init() より先に呼ぶ。
    theme::init(resolve_theme_mode(cli.theme));
    let mut terminal = ratatui::init();
    let kitty_protocol = enable_keyboard_enhancement();
    let _ = execute!(io::stdout(), EnableMouseCapture);
    let mut app = App::new(kitty_protocol, repo, runtime, target, files, store);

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

// CLI 引数 (--theme / MIEL_THEME) の選択を Palette の mode に落とす。
// `Auto` のときだけ terminal-colorsaurus に問い合わせ、失敗したら Dark。
// tmux / ssh 経由の環境や OSC 11 に応答しない端末では Err が返るので、
// エラーメッセージは出さず静かに fall back する。
fn resolve_theme_mode(choice: ThemeChoice) -> theme::ThemeMode {
    match choice {
        ThemeChoice::Dark => theme::ThemeMode::Dark,
        ThemeChoice::Light => theme::ThemeMode::Light,
        ThemeChoice::Auto => detect_theme_mode().unwrap_or(theme::ThemeMode::Dark),
    }
}

fn detect_theme_mode() -> Option<theme::ThemeMode> {
    use terminal_colorsaurus::{QueryOptions, ThemeMode as DetectedMode, theme_mode};
    match theme_mode(QueryOptions::default()).ok()? {
        DetectedMode::Dark => Some(theme::ThemeMode::Dark),
        DetectedMode::Light => Some(theme::ThemeMode::Light),
    }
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

        if let Some(request) = app.pending_editor.take() {
            suspend_for_editor(terminal, app, request)?;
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
        // bg highlight worker からの結果を取り込む。届いていれば次 tick で色付き再描画。
        app.poll_highlights();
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

// TUI を一時停止してsource fileまたはcomment用一時fileをエディタで開く。
fn suspend_for_editor(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    request: EditorRequest,
) -> io::Result<()> {
    let kitty = app.kitty_protocol;
    let _ = execute!(io::stdout(), DisableMouseCapture);
    if kitty {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    ratatui::restore();

    let (editor, path, line) = match &request {
        EditorRequest::File { editor, path, line } => {
            (editor.as_str(), path.as_path(), Some(*line))
        }
        EditorRequest::Comment { editor, file } => (editor.as_str(), file.path(), None),
    };
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or_default();
    let mut command = Command::new(program);
    command.args(parts);
    if let Some(line) = line {
        command.arg(format!("+{line}"));
    }
    let status = command.arg(path).status();

    *terminal = ratatui::init();
    if kitty {
        enable_keyboard_enhancement();
    }
    let _ = execute!(io::stdout(), EnableMouseCapture);
    match (status, request) {
        (Ok(status), EditorRequest::File { .. }) if status.success() => app.reload(),
        (Ok(status), EditorRequest::Comment { file, .. }) if status.success() => {
            match std::fs::read_to_string(file.path()) {
                Ok(buffer) => app.apply_comment_editor(buffer),
                Err(err) => app.status_message = Some(format!("comment editor read failed: {err}")),
            }
        }
        (Ok(status), _) => {
            app.status_message = Some(format!("editor exited with {status}"));
        }
        (Err(err), _) => app.status_message = Some(format!("editor failed: {err}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};
    use notify::event::{AccessKind, CreateKind, ModifyKind, RemoveKind};
    use notify::{Event, EventKind};

    use super::{
        Cli, CliCommand, SkillTarget, ThemeChoice, fs_event_may_change_worktree, resolve_theme_mode,
    };
    use crate::theme;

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
    fn clap_theme_defaults_to_auto_and_accepts_light_and_dark() {
        let cli = Cli::try_parse_from(["miel"]).unwrap();
        assert!(matches!(cli.theme, ThemeChoice::Auto));

        let cli = Cli::try_parse_from(["miel", "--theme", "light"]).unwrap();
        assert!(matches!(cli.theme, ThemeChoice::Light));

        let cli = Cli::try_parse_from(["miel", "--theme", "dark"]).unwrap();
        assert!(matches!(cli.theme, ThemeChoice::Dark));

        // 無効な値は拒否する。
        assert!(Cli::try_parse_from(["miel", "--theme", "sepia"]).is_err());
    }

    #[test]
    fn resolve_theme_mode_returns_the_explicit_choice_verbatim() {
        // detect 経路 (Auto) を触ると terminal 依存になるので、Dark/Light だけを検証する。
        assert_eq!(
            resolve_theme_mode(ThemeChoice::Dark),
            theme::ThemeMode::Dark
        );
        assert_eq!(
            resolve_theme_mode(ThemeChoice::Light),
            theme::ThemeMode::Light
        );
    }

    #[test]
    fn clap_parses_range_and_pr_targets() {
        Cli::command().debug_assert();

        let cli = Cli::try_parse_from(["miel", "main...feature"]).unwrap();
        assert_eq!(cli.range.as_deref(), Some("main...feature"));
        assert!(cli.command.is_none());

        let cli = Cli::try_parse_from(["miel", "--pr", "123"]).unwrap();
        assert_eq!(cli.pr, Some(123));

        // subcommand 名は range より優先する
        let cli = Cli::try_parse_from(["miel", "review"]).unwrap();
        assert!(matches!(cli.command, Some(CliCommand::Review)));

        assert!(Cli::try_parse_from(["miel", "main", "--pr", "1"]).is_err());
        assert!(Cli::try_parse_from(["miel", "--pr", "abc"]).is_err());
        assert!(Cli::try_parse_from(["miel", "main", "wait"]).is_err());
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
