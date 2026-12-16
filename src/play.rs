//! The terminal side of `play`: keys, status line and stream errors.

use std::io::{IsTerminal, Write, stderr, stdin, stdout};
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};
use std::time::Duration;
use std::{panic, process};

use anyhow::{Context, Result};
use crossterm::cursor::MoveToColumn;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{self, Clear, ClearType};
use crossterm::{execute, queue, style::Print};

use crate::audio::{self, Shared};
use crate::cli::PlayArgs;
use crate::setup;

/// Voices per engine; fewer than `render` uses, to stay within the real-time
/// budget of the audio callback.
const MAXIMUM_POLYPHONY: usize = 64;
const SEEK_STEP_SECS: i32 = 5;
const VOLUME_STEP: i16 = 5;

#[derive(Debug, PartialEq, Eq)]
enum Action {
    TogglePause,
    Seek(i32),
    Volume(i16),
    Quit,
}

/// Map a key event to an action. Releases are ignored, because Windows
/// reports both the press and the release; repeats count as presses so that a
/// held arrow key keeps seeking.
fn action(key: KeyEvent) -> Option<Action> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    match key.code {
        KeyCode::Char(' ') => Some(Action::TogglePause),
        KeyCode::Left => Some(Action::Seek(-SEEK_STEP_SECS)),
        KeyCode::Right => Some(Action::Seek(SEEK_STEP_SECS)),
        KeyCode::Up => Some(Action::Volume(VOLUME_STEP)),
        KeyCode::Down => Some(Action::Volume(-VOLUME_STEP)),
        KeyCode::Char('q' | 'Q') | KeyCode::Esc => Some(Action::Quit),
        // Raw mode turns Ctrl+C into a key event instead of a signal.
        // Caps Lock and Shift make the letter upper case.
        KeyCode::Char('c' | 'C') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            Some(Action::Quit)
        }
        _ => None,
    }
}

/// Leave the terminal as it was: no status line, no raw mode. Safe to call
/// when neither is active.
fn restore_terminal() {
    let _ = execute!(stderr(), MoveToColumn(0), Clear(ClearType::CurrentLine));
    let _ = terminal::disable_raw_mode();
}

/// Restores the terminal on every return, including errors, so that `main`
/// prints its message on a normal terminal.
struct TerminalGuard;

impl TerminalGuard {
    fn new() -> Result<Self> {
        terminal::enable_raw_mode().context("failed to enable raw mode")?;
        Ok(TerminalGuard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

pub fn run(args: &PlayArgs) -> Result<()> {
    let sample_rate = match args.common.sample_rate {
        Some(rate) => rate,
        None => audio::default_sample_rate()?,
    };
    let playback = setup::open(&args.common, sample_rate, MAXIMUM_POLYPHONY, None)?;
    let duration = playback.duration_secs();

    let interactive = stdin().is_terminal() && stdout().is_terminal() && stderr().is_terminal();

    // A panic in the audio callback happens on cpal's thread. Without the exit
    // the main loop would wait for ever, in raw mode.
    let previous_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if interactive {
            restore_terminal();
        }
        previous_hook(info);
        process::exit(101);
    }));

    let shared = Arc::new(Shared::new(args.volume));
    let (error_tx, errors) = mpsc::channel();
    let _stream = audio::start(playback, sample_rate, shared.clone(), error_tx)?;

    let _guard = if interactive {
        Some(TerminalGuard::new()?)
    } else {
        None
    };
    let mut last_status = String::new();
    loop {
        if interactive {
            if event::poll(Duration::from_millis(100))? {
                loop {
                    if let Event::Key(key) = event::read()?
                        && let Some(action) = action(key)
                    {
                        match action {
                            Action::TogglePause => {
                                shared.paused.fetch_xor(true, Ordering::Relaxed);
                            }
                            Action::Seek(secs) => {
                                shared.seek_secs.fetch_add(secs, Ordering::Relaxed);
                            }
                            Action::Volume(step) => {
                                let volume = i16::from(shared.volume.load(Ordering::Relaxed));
                                shared
                                    .volume
                                    .store((volume + step).clamp(0, 100) as u8, Ordering::Relaxed);
                            }
                            Action::Quit => return Ok(()),
                        }
                    }
                    if !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
            }
        } else if let Ok(err) = errors.recv_timeout(Duration::from_millis(50)) {
            handle_stream_error(err)?;
        }
        while let Ok(err) = errors.try_recv() {
            handle_stream_error(err)?;
        }
        if shared.finished.load(Ordering::Relaxed) {
            return Ok(());
        }

        if interactive {
            let status = format!(
                "{} / {}  {}  volume {}%",
                clock(shared.position_ms.load(Ordering::Relaxed) as f64 / 1000.0),
                clock(duration),
                if shared.paused.load(Ordering::Relaxed) {
                    "paused"
                } else {
                    "playing"
                },
                shared.volume.load(Ordering::Relaxed)
            );
            if status != last_status {
                let mut err = stderr();
                queue!(
                    err,
                    MoveToColumn(0),
                    Clear(ClearType::CurrentLine),
                    Print(&status)
                )?;
                err.flush()?;
                last_status = status;
            }
        }
    }
}

/// cpal documents that audio continues after these, so they are not fatal.
fn handle_stream_error(err: cpal::Error) -> Result<()> {
    use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
    if matches!(err.kind(), Xrun | RealtimeDenied | DeviceChanged) {
        log::info!("audio stream: {err}");
        return Ok(());
    }
    Err(anyhow::Error::new(err).context("audio stream error"))
}

fn clock(secs: f64) -> String {
    let secs = secs as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn every_key_maps_to_its_action() {
        let cases = [
            (KeyCode::Char(' '), Some(Action::TogglePause)),
            (KeyCode::Left, Some(Action::Seek(-5))),
            (KeyCode::Right, Some(Action::Seek(5))),
            (KeyCode::Up, Some(Action::Volume(5))),
            (KeyCode::Down, Some(Action::Volume(-5))),
            (KeyCode::Char('q'), Some(Action::Quit)),
            (KeyCode::Char('Q'), Some(Action::Quit)),
            (KeyCode::Esc, Some(Action::Quit)),
            (KeyCode::Char('x'), None),
            (KeyCode::Enter, None),
        ];
        for (code, expected) in cases {
            assert_eq!(action(key(code)), expected, "{code:?}");
        }
    }

    #[test]
    fn releases_are_ignored_and_repeats_are_accepted() {
        let release =
            KeyEvent::new_with_kind(KeyCode::Right, KeyModifiers::NONE, KeyEventKind::Release);
        assert_eq!(action(release), None);
        let repeat =
            KeyEvent::new_with_kind(KeyCode::Right, KeyModifiers::NONE, KeyEventKind::Repeat);
        assert_eq!(action(repeat), Some(Action::Seek(5)));
    }

    #[test]
    fn ctrl_c_quits_and_plain_c_does_not() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(action(ctrl_c), Some(Action::Quit));
        let caps_lock = KeyEvent::new(KeyCode::Char('C'), KeyModifiers::CONTROL);
        assert_eq!(action(caps_lock), Some(Action::Quit));
        assert_eq!(action(key(KeyCode::Char('c'))), None);
    }

    #[test]
    fn the_clock_shows_minutes_and_seconds() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(42.9), "0:42");
        assert_eq!(clock(195.0), "3:15");
    }
}
