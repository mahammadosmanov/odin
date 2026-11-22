//! Odin's terminal UI. It talks to the engine only through protocol ops and
//! events (`docs/PLAN.md` §4.1), so the same UI can later attach to a remote
//! engine.
//!
//! Rendering is inline: finished output goes into the terminal's own
//! scrollback, and only the live area at the bottom is redrawn (see
//! [`render`]). A fullscreen mode comes later.

mod app;
mod editor;
mod render;
mod style;

use std::io::Write;
use std::time::Duration;

use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange,
    Event as Input, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
};
use crossterm::{execute, terminal};
use odin_protocol::{Event, Op};
use tokio::sync::mpsc;

use app::App;
pub use app::Config;
use render::Screen;

/// What the session left behind.
#[derive(Debug, Clone)]
pub struct Exit {
    pub thread_id: String,
}

/// Runs the UI until the user quits. Ops go to the engine on `ops`; engine
/// events arrive on `events`. Needs a terminal on stdin and stdout.
pub async fn run(
    config: Config,
    ops: mpsc::UnboundedSender<Op>,
    mut events: mpsc::UnboundedReceiver<Event>,
) -> std::io::Result<Exit> {
    let _terminal = Terminal::enter()?;
    let (width, height) = terminal::size()?;
    let mut screen = Screen::new(width, height);
    let mut app = App::new(config, usize::from(width), usize::from(height));

    // crossterm reads input with a blocking call, so it gets its own thread.
    let (keys_tx, mut keys) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(input) = crossterm::event::read() {
            if keys_tx.send(input).is_err() {
                break;
            }
        }
    });
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut stdout = std::io::stdout();
    loop {
        let history = app.take_history();
        let mut bytes = screen.draw(&history, &app.frame());
        if let Some(text) = app.notify.take() {
            // OSC 9 desktop notification, then a bell for terminals without it.
            bytes.extend_from_slice(format!("\x1b]9;{text}\x07\x07").as_bytes());
        }
        if !bytes.is_empty() {
            stdout.write_all(&bytes)?;
            stdout.flush()?;
        }
        for op in app.ops.drain(..) {
            if ops.send(op).is_err() {
                app.quit = true;
            }
        }
        if app.quit {
            break;
        }
        tokio::select! {
            input = keys.recv() => match input {
                Some(Input::Key(key)) => app.on_key(key),
                Some(Input::Paste(text)) => app.on_paste(&text),
                Some(Input::FocusGained) => app.focused = true,
                Some(Input::FocusLost) => app.focused = false,
                Some(Input::Resize(width, height)) => {
                    screen.resize(width, height);
                    app.width = usize::from(width);
                    app.height = usize::from(height);
                }
                Some(_) => {}
                None => break,
            },
            event = events.recv() => match event {
                Some(event) => {
                    app.on_event(event);
                    // Draw once per burst of stream deltas.
                    while let Ok(event) = events.try_recv() {
                        app.on_event(event);
                    }
                }
                None => break,
            },
            _ = tick.tick(), if app.running() => app.tick += 1,
        }
    }
    stdout.write_all(&screen.clear())?;
    stdout.flush()?;
    Ok(Exit {
        thread_id: app.thread_id,
    })
}

/// Raw mode, bracketed paste, and (where supported) unambiguous key codes,
/// undone on drop and on panic.
struct Terminal {
    keyboard: bool,
}

impl Terminal {
    fn enter() -> std::io::Result<Self> {
        terminal::enable_raw_mode()?;
        // Shift+Enter and a lone Esc are only distinct with this protocol.
        let keyboard = terminal::supports_keyboard_enhancement().unwrap_or(false);
        let mut stdout = std::io::stdout();
        execute!(stdout, EnableBracketedPaste, EnableFocusChange)?;
        if keyboard {
            execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
        }
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore(keyboard);
            previous(info);
        }));
        Ok(Self { keyboard })
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore(self.keyboard);
    }
}

fn restore(keyboard: bool) {
    let mut stdout = std::io::stdout();
    if keyboard {
        let _ = execute!(stdout, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(stdout, DisableBracketedPaste, DisableFocusChange);
    let _ = terminal::disable_raw_mode();
    let _ = stdout.write_all(b"\x1b[?25h");
    let _ = stdout.flush();
}
