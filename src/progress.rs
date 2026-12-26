//! Zero-dependency full-width terminal progress bar with left-to-right arrows.

use std::io::{self, IsTerminal, Write};
use std::time::{Duration, Instant};

pub struct TerminalProgress {
    width: usize,
    is_tty: bool,
    last_draw: Instant,
    last_stage_key: String,
    active_line: bool,
}

impl TerminalProgress {
    pub fn new() -> Self {
        let is_tty = io::stderr().is_terminal();
        let width = detect_terminal_width();
        Self {
            width,
            is_tty,
            last_draw: Instant::now() - Duration::from_secs(1),
            last_stage_key: String::new(),
            active_line: false,
        }
    }

    /// Updates the progress indicator (`fraction` in `0.0..=1.0`).
    /// `stage_key` identifies the logical stage so non-TTY logs emit one clean line per stage.
    pub fn update(&mut self, stage_key: &str, label: &str, fraction: f32) {
        let frac = fraction.clamp(0.0, 1.0);
        let stage_changed = self.last_stage_key != stage_key;

        if self.is_tty {
            // Throttle intra-stage redraws to ~30fps while always drawing stage transitions
            if !stage_changed && self.last_draw.elapsed() < Duration::from_millis(32) && frac < 1.0 {
                return;
            }
            self.last_stage_key = stage_key.to_string();
            self.last_draw = Instant::now();
            self.draw_tty_line(label, frac, false);
        } else if stage_changed {
            self.last_stage_key = stage_key.to_string();
            let line = self.format_plain_line(label, frac, false);
            let _ = writeln!(io::stderr(), "{line}");
        }
    }

    /// Prints a warning message cleanly without corrupting an active TTY progress line.
    pub fn warn(&mut self, message: &str) {
        let mut err = io::stderr();
        if self.is_tty && self.active_line {
            let _ = write!(err, "\r\x1b[2K");
            self.active_line = false;
        }
        let _ = writeln!(err, "Warning: {message}");
        let _ = err.flush();
    }

    /// Completes the progress bar at 100% with arrows spanning all the way to the right edge.
    pub fn finish(&mut self, label: &str) {
        let mut err = io::stderr();
        if self.is_tty {
            self.draw_tty_line(label, 1.0, true);
            let _ = writeln!(err);
            let _ = err.flush();
            self.active_line = false;
        } else {
            let line = self.format_plain_line(label, 1.0, true);
            let _ = writeln!(err, "{line}");
            let _ = err.flush();
        }
    }

    fn compute_layout(&self) -> (usize, usize) {
        // Reserve 1 column safety margin so terminals never auto-wrap on the rightmost cell.
        let usable = self.width.saturating_sub(1).max(48);
        // Line shape: "<icon> <label> [<arrows...>] 100%"
        // Fixed overhead: 2 ("▶ ") + 2 (" [") + 1 ("]") + 5 (" 100%") = 10 columns
        let label_w = (usable * 36 / 100).clamp(24, 44);
        let bar_w = usable.saturating_sub(10 + label_w).max(12);
        (label_w, bar_w)
    }

    fn draw_tty_line(&mut self, label: &str, frac: f32, done: bool) {
        let (label_w, bar_w) = self.compute_layout();
        let fit_label = fit_to_width(label, label_w);
        let filled = ((frac * bar_w as f32).round() as usize).min(bar_w);
        let empty = bar_w.saturating_sub(filled);
        let pct = (frac * 100.0).round() as u32;

        let arrows = ">".repeat(filled);
        let track = "·".repeat(empty);

        let mut err = io::stderr();
        if done {
            let _ = write!(
                err,
                "\r\x1b[2K\x1b[32m✓\x1b[0m {fit_label} [\x1b[32m{arrows}\x1b[0m\x1b[2m{track}\x1b[0m] {pct:3}%"
            );
        } else {
            let _ = write!(
                err,
                "\r\x1b[2K\x1b[36m▶\x1b[0m {fit_label} [\x1b[36m{arrows}\x1b[0m\x1b[2m{track}\x1b[0m] {pct:3}%"
            );
        }
        let _ = err.flush();
        self.active_line = true;
    }

    fn format_plain_line(&self, label: &str, frac: f32, done: bool) -> String {
        let (label_w, bar_w) = self.compute_layout();
        let fit_label = fit_to_width(label, label_w);
        let filled = ((frac * bar_w as f32).round() as usize).min(bar_w);
        let empty = bar_w.saturating_sub(filled);
        let pct = (frac * 100.0).round() as u32;
        let icon = if done { "✓" } else { "▶" };
        format!(
            "{icon} {fit_label} [{}{}] {pct:3}%",
            ">".repeat(filled),
            "·".repeat(empty)
        )
    }
}

impl Drop for TerminalProgress {
    fn drop(&mut self) {
        if self.is_tty && self.active_line {
            let mut err = io::stderr();
            let _ = write!(err, "\r\x1b[2K");
            let _ = err.flush();
            self.active_line = false;
        }
    }
}

fn fit_to_width(text: &str, width: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= width {
        let mut s: String = chars.into_iter().collect();
        for _ in 0..(width - s.chars().count()) {
            s.push(' ');
        }
        s
    } else if width >= 2 {
        let mut s: String = chars.into_iter().take(width - 1).collect();
        s.push('…');
        s
    } else {
        chars.into_iter().take(width).collect()
    }
}

fn detect_terminal_width() -> usize {
    if let Ok(cols) = std::env::var("COLUMNS") {
        if let Ok(w) = cols.trim().parse::<usize>() {
            if w >= 40 {
                return w.clamp(50, 200);
            }
        }
    }

    #[cfg(unix)]
    {
        use std::fs::File;
        use std::process::{Command, Stdio};
        if let Ok(tty) = File::open("/dev/tty") {
            if let Ok(out) = Command::new("stty")
                .arg("size")
                .stdin(Stdio::from(tty))
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .output()
            {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout);
                    if let Some(cols_str) = s.split_whitespace().nth(1) {
                        if let Ok(w) = cols_str.parse::<usize>() {
                            if w >= 40 {
                                return w.clamp(50, 200);
                            }
                        }
                    }
                }
            }
        }
    }

    80
}
