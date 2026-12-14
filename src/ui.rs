use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal,
    ExecutableCommand,
};
use std::io::{self, IsTerminal, Write};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

// ANSI colors (minimal, subtle, non-TUI)
pub const RESET: &str = "\x1b[0m";
pub const DIM: &str = "\x1b[2m";
pub const CYAN: &str = "\x1b[38;5;45m";
pub const VIOLET: &str = "\x1b[38;5;141m";
pub const GREEN: &str = "\x1b[38;5;114m";
pub const RED: &str = "\x1b[38;5;203m";
pub const GRAY: &str = "\x1b[38;5;244m";
pub const WHITE: &str = "\x1b[97m";

struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let mut stderr = io::stderr();
        let _ = stderr.execute(cursor::Show);
    }
}

pub enum LineOutcome {
    Submitted(String),
    Cancelled,
}

#[derive(Debug, PartialEq, Eq)]
enum KeyAction {
    Continue,
    Submit,
    Cancel,
}

fn apply_key_event(chars: &mut Vec<char>, cursor_pos: &mut usize, key: KeyEvent) -> KeyAction {
    // On Windows, AltGr is reported as CONTROL | ALT (e.g. |, \, {, }, [, ], @, ~ on EU layouts).
    // Only treat Ctrl/Alt as command modifiers when pressed exclusively.
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT);
    let alt_only = key.modifiers.contains(KeyModifiers::ALT)
        && !key.modifiers.contains(KeyModifiers::CONTROL);

    match key.code {
        KeyCode::Enter => KeyAction::Submit,
        KeyCode::Esc => KeyAction::Cancel,
        KeyCode::Char('c') if ctrl => KeyAction::Cancel,
        KeyCode::Backspace => {
            if *cursor_pos > 0 {
                *cursor_pos -= 1;
                chars.remove(*cursor_pos);
            }
            KeyAction::Continue
        }
        KeyCode::Delete => {
            if *cursor_pos < chars.len() {
                chars.remove(*cursor_pos);
            }
            KeyAction::Continue
        }
        KeyCode::Left => {
            *cursor_pos = cursor_pos.saturating_sub(1);
            KeyAction::Continue
        }
        KeyCode::Right => {
            if *cursor_pos < chars.len() {
                *cursor_pos += 1;
            }
            KeyAction::Continue
        }
        KeyCode::Home => {
            *cursor_pos = 0;
            KeyAction::Continue
        }
        KeyCode::End => {
            *cursor_pos = chars.len();
            KeyAction::Continue
        }
        KeyCode::Char('a') if ctrl => {
            *cursor_pos = 0;
            KeyAction::Continue
        }
        KeyCode::Char('e') if ctrl => {
            *cursor_pos = chars.len();
            KeyAction::Continue
        }
        KeyCode::Char('u') if ctrl => {
            chars.drain(0..*cursor_pos);
            *cursor_pos = 0;
            KeyAction::Continue
        }
        KeyCode::Char('k') if ctrl => {
            chars.truncate(*cursor_pos);
            KeyAction::Continue
        }
        KeyCode::Char('w') if ctrl => {
            if *cursor_pos > 0 {
                let end = *cursor_pos;
                while *cursor_pos > 0 && chars[*cursor_pos - 1].is_whitespace() {
                    *cursor_pos -= 1;
                }
                while *cursor_pos > 0 && !chars[*cursor_pos - 1].is_whitespace() {
                    *cursor_pos -= 1;
                }
                chars.drain(*cursor_pos..end);
            }
            KeyAction::Continue
        }
        KeyCode::Char(c) if !ctrl && !alt_only && !c.is_control() => {
            chars.insert(*cursor_pos, c);
            *cursor_pos += 1;
            KeyAction::Continue
        }
        _ => KeyAction::Continue,
    }
}

pub fn read_inline(
    prompt_rendered: &str,
    prompt_visible_width: usize,
    initial_text: &str,
    placeholder: Option<&str>,
    hint: Option<&str>,
    text_color: &str,
    clear_on_submit: bool,
) -> io::Result<LineOutcome> {
    let _guard = RawModeGuard::enter()?;
    let mut stderr = io::stderr();

    let mut chars: Vec<char> = initial_text.chars().collect();
    let mut cursor_pos: usize = chars.len();
    let mut prev_cursor_row: usize = 0;
    let mut prev_total_rows: usize = 1;

    let render = |stderr: &mut io::Stderr,
                  chars: &[char],
                  cursor_pos: usize,
                  prev_cursor_row: &mut usize,
                  prev_total_rows: &mut usize,
                  show_hint: bool|
     -> io::Result<()> {
        let win_width = terminal::size().map(|(w, _)| w as usize).unwrap_or(100).max(16);
        let indent_width = if win_width > prompt_visible_width + 12 {
            prompt_visible_width
        } else {
            2
        };
        let first_cap = win_width.saturating_sub(prompt_visible_width + 1).max(1);
        let cont_cap = win_width.saturating_sub(indent_width + 1).max(1);

        // Split chars into wrapped visual lines
        let mut lines: Vec<&[char]> = Vec::new();
        if chars.is_empty() {
            lines.push(&[]);
        } else {
            let mut offset = 0;
            let first_end = first_cap.min(chars.len());
            lines.push(&chars[offset..first_end]);
            offset = first_end;
            while offset < chars.len() {
                let end = (offset + cont_cap).min(chars.len());
                lines.push(&chars[offset..end]);
                offset = end;
            }
        }

        // Compute cursor (row, col)
        let (cursor_row, cursor_col) = if cursor_pos < first_cap {
            (0, prompt_visible_width + cursor_pos)
        } else {
            let rem = cursor_pos - first_cap;
            let row = 1 + (rem / cont_cap);
            let col = indent_width + (rem % cont_cap);
            if row >= lines.len() {
                lines.push(&[]);
            }
            (row, col)
        };

        // Build the entire frame atomically with DEC Mode 2026 synchronized output
        // and in-place \x1b[K erasing (never clearing before drawing -> zero flicker)
        let mut frame = String::with_capacity(256);
        frame.push_str("\x1b[?2026h\x1b[?25l");

        if *prev_cursor_row > 0 {
            frame.push_str(&format!("\x1b[{}A", *prev_cursor_row));
        }
        frame.push('\r');

        let cont_indent = " ".repeat(indent_width);

        for (i, line_slice) in lines.iter().enumerate() {
            if i == 0 {
                frame.push_str(prompt_rendered);
            } else {
                frame.push_str("\r\n");
                frame.push_str(&cont_indent);
            }

            if i == 0 && chars.is_empty() {
                if let Some(ph) = placeholder {
                    let truncated: String = ph.chars().take(first_cap).collect();
                    frame.push_str(GRAY);
                    frame.push_str(&truncated);
                    frame.push_str(RESET);
                }
            } else if !line_slice.is_empty() {
                let text: String = line_slice.iter().collect();
                frame.push_str(text_color);
                frame.push_str(&text);
                frame.push_str(RESET);
            }
            frame.push_str("\x1b[K");
        }

        let mut last_row = lines.len().saturating_sub(1);

        if show_hint {
            if let Some(h) = hint {
                let truncated_hint: String = h.chars().take(win_width.saturating_sub(4)).collect();
                frame.push_str("\r\n");
                frame.push_str(GRAY);
                frame.push_str("    ");
                frame.push_str(&truncated_hint);
                frame.push_str(RESET);
                frame.push_str("\x1b[K");
                last_row += 1;
            }
        }

        let total_rows = last_row + 1;
        // Clear any leftover rows below if the wrapped block shrank
        if total_rows < *prev_total_rows {
            let extra = *prev_total_rows - total_rows;
            for _ in 0..extra {
                frame.push_str("\r\n\x1b[2K");
            }
            frame.push_str(&format!("\x1b[{extra}A"));
        }

        if show_hint {
            if last_row > cursor_row {
                frame.push_str(&format!("\x1b[{}A", last_row - cursor_row));
            }
            frame.push_str(&format!("\x1b[{}G", cursor_col + 1));
            *prev_cursor_row = cursor_row;
        } else {
            *prev_cursor_row = last_row;
        }
        *prev_total_rows = total_rows;

        frame.push_str("\x1b[?25h\x1b[?2026l");
        stderr.write_all(frame.as_bytes())?;
        stderr.flush()?;
        Ok(())
    };

    let clear_all = |stderr: &mut io::Stderr, prev_cursor_row: usize| -> io::Result<()> {
        let mut frame = String::from("\x1b[?2026h");
        if prev_cursor_row > 0 {
            frame.push_str(&format!("\x1b[{prev_cursor_row}A"));
        }
        frame.push_str("\r\x1b[J\x1b[?2026l");
        stderr.write_all(frame.as_bytes())?;
        stderr.flush()?;
        Ok(())
    };

    render(
        &mut stderr,
        &chars,
        cursor_pos,
        &mut prev_cursor_row,
        &mut prev_total_rows,
        true,
    )?;

    loop {
        match event::read()? {
            Event::Resize(_, _) => {
                render(
                    &mut stderr,
                    &chars,
                    cursor_pos,
                    &mut prev_cursor_row,
                    &mut prev_total_rows,
                    true,
                )?;
            }
            Event::Key(key) => {
                if key.kind == KeyEventKind::Release {
                    continue;
                }

                // Process this key and any queued burst keys (e.g., Hex dictation paste) before re-rendering
                let mut current_key = Some(key);
                while let Some(ev) = current_key {
                    match apply_key_event(&mut chars, &mut cursor_pos, ev) {
                        KeyAction::Submit => {
                            if clear_on_submit {
                                clear_all(&mut stderr, prev_cursor_row)?;
                            } else {
                                render(
                                    &mut stderr,
                                    &chars,
                                    cursor_pos,
                                    &mut prev_cursor_row,
                                    &mut prev_total_rows,
                                    false,
                                )?;
                            }
                            let result: String = chars.into_iter().collect();
                            return Ok(LineOutcome::Submitted(result));
                        }
                        KeyAction::Cancel => {
                            clear_all(&mut stderr, prev_cursor_row)?;
                            return Ok(LineOutcome::Cancelled);
                        }
                        KeyAction::Continue => {}
                    }

                    // Drain immediately available burst key events without flickering
                    current_key = None;
                    while event::poll(Duration::from_millis(0))? {
                        if let Event::Key(next_key) = event::read()? {
                            if next_key.kind != KeyEventKind::Release {
                                current_key = Some(next_key);
                                break;
                            }
                        }
                    }
                }

                render(
                    &mut stderr,
                    &chars,
                    cursor_pos,
                    &mut prev_cursor_row,
                    &mut prev_total_rows,
                    true,
                )?;
            }
            _ => {}
        }
    }
}

pub enum SpinnerOutcome<T> {
    Done(T),
    Cancelled,
}

pub fn run_with_spinner<T, F>(work: F) -> io::Result<SpinnerOutcome<T>>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    // Avoid enabling raw mode or emitting ANSI spinner frames when non-interactive
    if !io::stderr().is_terminal() || !io::stdin().is_terminal() {
        return Ok(SpinnerOutcome::Done(work()));
    }

    let _guard = RawModeGuard::enter()?;
    let mut stderr = io::stderr();

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(work());
    });

    let frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    let mut idx = 0usize;
    let start = Instant::now();

    stderr.execute(cursor::Hide)?;

    loop {
        match rx.try_recv() {
            Ok(result) => {
                write!(stderr, "\r\x1b[2K")?;
                stderr.execute(cursor::Show)?;
                stderr.flush()?;
                return Ok(SpinnerOutcome::Done(result));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                write!(stderr, "\r\x1b[2K")?;
                stderr.execute(cursor::Show)?;
                stderr.flush()?;
                return Err(io::Error::other("Background task panicked"));
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }

        // Allow Esc or Ctrl+C to cancel while thinking
        while event::poll(Duration::from_millis(0))? {
            if let Event::Key(KeyEvent {
                code,
                modifiers,
                kind,
                ..
            }) = event::read()?
            {
                if kind == KeyEventKind::Release {
                    continue;
                }
                let ctrl_c = code == KeyCode::Char('c')
                    && modifiers.contains(KeyModifiers::CONTROL)
                    && !modifiers.contains(KeyModifiers::ALT);
                if code == KeyCode::Esc || ctrl_c {
                    write!(stderr, "\r\x1b[2K")?;
                    stderr.execute(cursor::Show)?;
                    stderr.flush()?;
                    return Ok(SpinnerOutcome::Cancelled);
                }
            }
        }

        let spinner = frames[idx % frames.len()];
        idx += 1;
        let secs = start.elapsed().as_secs_f32();
        let elapsed = if secs >= 1.0 {
            format!(" {GRAY}({secs:.1}s){RESET}")
        } else {
            String::new()
        };

        let frame = format!(
            "\x1b[?2026h\r  {CYAN}{spinner}{RESET} {VIOLET}atrophy{RESET} {DIM}thinking...{RESET}{elapsed}\x1b[K\x1b[?2026l"
        );
        stderr.write_all(frame.as_bytes())?;
        stderr.flush()?;

        thread::sleep(Duration::from_millis(80));
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_key_event, KeyAction};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn accepts_windows_altgr_characters() {
        let mut chars = Vec::new();
        let mut cursor = 0;
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;

        for ch in ['|', '\\', '{', '}', '[', ']', '@', '~'] {
            let action = apply_key_event(&mut chars, &mut cursor, KeyEvent::new(KeyCode::Char(ch), altgr));
            assert_eq!(action, KeyAction::Continue);
        }

        let text: String = chars.into_iter().collect();
        assert_eq!(text, r"|\{}[]@~");
        assert_eq!(cursor, 8);
    }

    #[test]
    fn handles_ctrl_and_ignores_alt_only_and_control_chars() {
        let mut chars: Vec<char> = "Get-ChildItem | Select".chars().collect();
        let mut cursor = chars.len();

        // Alt+x should be ignored
        assert_eq!(
            apply_key_event(&mut chars, &mut cursor, KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT)),
            KeyAction::Continue
        );
        // Raw control char should be ignored
        assert_eq!(
            apply_key_event(&mut chars, &mut cursor, KeyEvent::new(KeyCode::Char('\x07'), KeyModifiers::NONE)),
            KeyAction::Continue
        );
        assert_eq!(chars.iter().collect::<String>(), "Get-ChildItem | Select");

        // Ctrl+W deletes last word
        assert_eq!(
            apply_key_event(&mut chars, &mut cursor, KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)),
            KeyAction::Continue
        );
        assert_eq!(chars.iter().collect::<String>(), "Get-ChildItem | ");

        // Ctrl+C cancels
        assert_eq!(
            apply_key_event(&mut chars, &mut cursor, KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            KeyAction::Cancel
        );

        // Ctrl+Alt+C (AltGr) does NOT cancel if it produces 'c' or another char
        assert_eq!(
            apply_key_event(
                &mut chars,
                &mut cursor,
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL | KeyModifiers::ALT)
            ),
            KeyAction::Continue
        );
    }
}
