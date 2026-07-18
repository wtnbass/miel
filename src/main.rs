mod app;
mod git;
mod review;
mod state;
mod ui;

use std::io;

use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, Event, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::supports_keyboard_enhancement;

use app::App;

fn main() -> anyhow::Result<()> {
    // TUI 初期化前に読むことで、リポジトリ外などのエラーを画面を汚さず表示する
    let repo = git::open()?;
    let files = git::collect_diff(&repo)?;
    let store = state::Store::load(&repo)?;
    let mut terminal = ratatui::init();
    let kitty_protocol = enable_keyboard_enhancement();
    let mut app = App::new(kitty_protocol, repo, files, store);
    let result = run(&mut terminal, &mut app);
    if kitty_protocol {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    ratatui::restore();
    Ok(result?)
}

// kitty keyboard protocol がないと Ctrl+j がレガシー入力で LF となり
// Enter と区別できない (design doc 決定 15)。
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

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    while !app.should_quit {
        terminal.draw(|frame| ui::draw(frame, app))?;
        if let Event::Key(key) = event::read()? {
            app.handle_key(key);
        }
    }
    Ok(())
}
