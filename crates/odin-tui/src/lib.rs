//! Odin's terminal UI. It talks to the engine only through protocol ops and
//! events (`docs/PLAN.md` §4.1), so the same UI can later attach to a remote
//! engine.
//!
//! Rendering is inline: finished output goes into the terminal's own
//! scrollback, and only the live area at the bottom is redrawn (see
//! `render`). `Config::fullscreen` uses the alternate screen instead,
//! with the transcript in a scrollable viewport (PgUp/PgDn).

#![warn(missing_docs)]

mod app;
mod editor;
mod render;
mod status;
mod style;

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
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
use render::{Frame, FullScreen, Screen};

/// Transcript lines one PgUp/PgDn moves in fullscreen mode.
const PAGE: isize = 10;

/// The inline or the fullscreen renderer.
enum Renderer {
    Inline(Screen),
    Full(FullScreen),
}

impl Renderer {
    fn draw(&mut self, history: &[String], frame: &Frame) -> Vec<u8> {
        match self {
            Self::Inline(screen) => screen.draw(history, frame),
            Self::Full(screen) => screen.draw(history, frame),
        }
    }

    fn resize(&mut self, width: u16, height: u16) {
        match self {
            Self::Inline(screen) => screen.resize(width, height),
            Self::Full(screen) => screen.resize(width, height),
        }
    }
}

/// What the session left behind.
#[derive(Debug, Clone)]
pub struct Exit {
    /// The session that was open at the end.
    pub thread_id: String,
}

/// Runs the UI until the user quits. Ops go to the engine on `ops`; engine
/// events arrive on `events`. Needs a terminal on stdin and stdout.
pub async fn run(
    config: Config,
    ops: mpsc::UnboundedSender<Op>,
    mut events: mpsc::UnboundedReceiver<Event>,
) -> std::io::Result<Exit> {
    let fullscreen = config.fullscreen;
    let _terminal = Terminal::enter(fullscreen)?;
    let (width, height) = terminal::size()?;
    let mut screen = if fullscreen {
        Renderer::Full(FullScreen::new(width, height))
    } else {
        Renderer::Inline(Screen::new(width, height))
    };
    let mut app = App::new(config, usize::from(width), usize::from(height));

    // crossterm reads input with a blocking call, so it gets its own thread.
    // It polls so it can pause while an external editor owns the terminal.
    let (keys_tx, mut keys) = mpsc::unbounded_channel();
    let paused = std::sync::Arc::new(AtomicBool::new(false));
    let (paused_tx, paused_rx) = std::sync::mpsc::channel();
    let pause = paused.clone();
    std::thread::spawn(move || {
        let mut told = false;
        loop {
            if pause.load(Ordering::Relaxed) {
                if !told && paused_tx.send(()).is_err() {
                    break;
                }
                told = true;
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            told = false;
            match crossterm::event::poll(Duration::from_millis(50)) {
                Ok(false) => {}
                Ok(true) => {
                    let sent = crossterm::event::read().map(|input| keys_tx.send(input));
                    if !matches!(sent, Ok(Ok(()))) {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // Status line: updates wait 300 ms so bursts run the command once
    // (Claude Code's debounce); a newer run replaces (kills) a running one.
    let status_command = app.status_command().map(str::to_owned);
    let mut status_at: Option<tokio::time::Instant> = None;
    let mut status_job: Option<std::pin::Pin<Box<dyn Future<Output = Vec<String>>>>> = None;
    let mut refresh = app
        .status_refresh()
        .map(|every| tokio::time::interval_at(tokio::time::Instant::now() + every, every));

    // no-color.org: a non-empty NO_COLOR turns off color (not other styling).
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    let mut stdout = std::io::stdout();
    // Every transcript line so far, for switching renderers mid-session.
    let mut all: Vec<String> = Vec::new();
    let mut full_from = 0;
    loop {
        if app.status_due && status_command.is_some() {
            status_at = Some(tokio::time::Instant::now() + Duration::from_millis(300));
        }
        app.status_due = false;
        let mut history = app.take_history();
        all.extend(history.iter().cloned());
        if std::mem::take(&mut app.toggle_screen) {
            let (width, height) = terminal::size()?;
            screen = match screen {
                Renderer::Inline(mut inline) => {
                    stdout.write_all(&inline.clear())?;
                    execute!(stdout, terminal::EnterAlternateScreen)?;
                    FULLSCREEN.store(true, Ordering::Relaxed);
                    // The full view starts with the whole transcript.
                    history.clone_from(&all);
                    full_from = all.len();
                    Renderer::Full(FullScreen::new(width, height))
                }
                Renderer::Full(_) => {
                    execute!(stdout, terminal::LeaveAlternateScreen)?;
                    FULLSCREEN.store(false, Ordering::Relaxed);
                    // Scrollback gets what was shown only in the full view.
                    history = all[full_from.min(all.len())..].to_vec();
                    Renderer::Inline(Screen::new(width, height))
                }
            };
        }
        let mut bytes = screen.draw(&history, &app.frame());
        if let Some(text) = app.notify.take() {
            // OSC 9 desktop notification, then a bell for terminals without it.
            bytes.extend_from_slice(format!("\x1b]9;{text}\x07\x07").as_bytes());
        }
        if no_color {
            bytes = render::strip_color(&String::from_utf8_lossy(&bytes)).into_bytes();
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
        let transcript = std::mem::take(&mut app.open_transcript);
        if transcript || std::mem::take(&mut app.external_edit) {
            paused.store(true, Ordering::Relaxed);
            let _ = paused_rx.recv_timeout(Duration::from_secs(1));
            if let Renderer::Inline(inline) = &mut screen {
                stdout.write_all(&inline.clear())?;
                stdout.flush()?;
            }
            _terminal.suspend();
            let text = if transcript {
                render::clean(&all.join("\n"))
            } else {
                app.editor.text().to_owned()
            };
            let edited = edit_externally(&text).await;
            _terminal.resume()?;
            paused.store(false, Ordering::Relaxed);
            let (width, height) = terminal::size()?;
            screen.resize(width, height);
            match edited {
                // The transcript is for reading; edits to it are dropped.
                Ok(_) if transcript => {}
                Ok(text) => app.editor.set(text),
                Err(error) => app.warn(&error),
            }
            continue;
        }
        tokio::select! {
            input = keys.recv() => match input {
                Some(Input::Key(key)) => match (&mut screen, key.code) {
                    (Renderer::Full(full), crossterm::event::KeyCode::PageUp) => {
                        full.scroll(PAGE);
                    }
                    (Renderer::Full(full), crossterm::event::KeyCode::PageDown) => {
                        full.scroll(-PAGE);
                    }
                    // In-app search (escape-hatch lesson, notes
                    // `ui_ux_patterns.md`; the key is Odin's choice): the
                    // input text, older on repeat.
                    (Renderer::Full(full), crossterm::event::KeyCode::Char('o'))
                        if key.modifiers.contains(crossterm::event::KeyModifiers::CONTROL) =>
                    {
                        if !full.search(app.editor.text()) {
                            app.warn(&format!("Not found above: {}", app.editor.text()));
                        }
                    }
                    _ => app.on_key(key),
                },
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
            _ = async { refresh.as_mut().expect("guarded").tick().await }, if refresh.is_some() => {
                app.status_due = true;
            }
            () = sleep_until(status_at), if status_at.is_some() => {
                status_at = None;
                if let Some(command) = &status_command {
                    status_job = Some(Box::pin(status::run(command.clone(), app.status_input(), app.width)));
                }
            }
            rows = async { status_job.as_mut().expect("guarded").await }, if status_job.is_some() => {
                status_job = None;
                app.status = rows;
            }
        }
    }
    if let Renderer::Inline(inline) = &mut screen {
        stdout.write_all(&inline.clear())?;
        stdout.flush()?;
    }
    Ok(Exit {
        thread_id: app.thread_id,
    })
}

/// Opens `text` in `$VISUAL` or `$EDITOR` (run by `sh`, so it may hold
/// flags such as `code -w`) and returns the saved text without its final
/// newline. The temp file is private (0600) and removed afterwards.
async fn edit_externally(text: &str) -> Result<String, String> {
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .find_map(|name| {
            std::env::var(name)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .ok_or("set $VISUAL or $EDITOR to use an editor (Ctrl+G, /transcript)")?;
    let path = std::env::temp_dir().join(format!(
        "odin-prompt-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos())
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let result = async {
        options
            .open(&path)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .map_err(|error| format!("editor: {error}"))?;
        let status = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(format!("{editor} \"$1\""))
            .arg("odin")
            .arg(&path)
            .status()
            .await
            .map_err(|error| format!("editor: {error}"))?;
        if !status.success() {
            return Err(format!("the editor exited with {status}; nothing changed"));
        }
        let mut edited =
            std::fs::read_to_string(&path).map_err(|error| format!("editor: {error}"))?;
        if edited.ends_with('\n') {
            edited.pop();
        }
        Ok(edited)
    }
    .await;
    let _ = std::fs::remove_file(&path);
    result
}

async fn sleep_until(at: Option<tokio::time::Instant>) {
    if let Some(at) = at {
        tokio::time::sleep_until(at).await;
    }
}

/// Raw mode, bracketed paste, and (where supported) unambiguous key codes,
/// undone on drop and on panic.
struct Terminal {
    keyboard: bool,
}

/// The alternate screen is on; `/fullscreen` changes it at runtime, so the
/// panic hook and drop read it here.
static FULLSCREEN: AtomicBool = AtomicBool::new(false);

impl Terminal {
    fn enter(fullscreen: bool) -> std::io::Result<Self> {
        terminal::enable_raw_mode()?;
        if fullscreen {
            execute!(std::io::stdout(), terminal::EnterAlternateScreen)?;
        }
        FULLSCREEN.store(fullscreen, Ordering::Relaxed);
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

impl Terminal {
    /// Gives the terminal back (for an external editor).
    fn suspend(&self) {
        restore(self.keyboard);
    }

    /// Takes the terminal again after `suspend`.
    fn resume(&self) -> std::io::Result<()> {
        terminal::enable_raw_mode()?;
        let mut stdout = std::io::stdout();
        if FULLSCREEN.load(Ordering::Relaxed) {
            execute!(stdout, terminal::EnterAlternateScreen)?;
        }
        execute!(stdout, EnableBracketedPaste, EnableFocusChange)?;
        if self.keyboard {
            execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
        }
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore(self.keyboard);
    }
}

fn restore(keyboard: bool) {
    let mut stdout = std::io::stdout();
    if FULLSCREEN.load(Ordering::Relaxed) {
        let _ = execute!(stdout, terminal::LeaveAlternateScreen);
    }
    if keyboard {
        let _ = execute!(stdout, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(stdout, DisableBracketedPaste, DisableFocusChange);
    let _ = terminal::disable_raw_mode();
    let _ = stdout.write_all(b"\x1b[?25h");
    let _ = stdout.flush();
}
