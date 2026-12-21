//! Interactive TUI (ratatui + crossterm).
//!
//! Panes: variable sets (single selection), templates (with status) and a
//! live unified diff preview for the selected template.

use std::time::Duration;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};
use unicode_width::UnicodeWidthChar;

use crate::engine::{
    diff_lines, render_and_write_messages, DiffKind, DiffLine, Outcome, TemplateStatus, Thempl,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Sets,
    Templates,
    Preview,
}

impl Focus {
    fn next(self) -> Self {
        match self {
            Focus::Sets => Focus::Templates,
            Focus::Templates => Focus::Preview,
            Focus::Preview => Focus::Sets,
        }
    }

    fn prev(self) -> Self {
        match self {
            Focus::Sets => Focus::Preview,
            Focus::Templates => Focus::Sets,
            Focus::Preview => Focus::Templates,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LogLevel {
    Info,
    Warn,
    Error,
    Event,
}

struct LogEntry {
    level: LogLevel,
    text: String,
}

enum Preview {
    Empty,
    Error { name: String, error: String },
    Clean { name: String },
    Diff { name: String, lines: Vec<DiffLine> },
}

struct App {
    engine: Thempl,
    base_vars: Vec<String>,
    var_sets: Vec<String>,
    active_set: Option<String>,
    outcomes: Vec<Outcome>,
    set_idx: usize,
    tpl_idx: usize,
    set_state: ListState,
    tpl_state: ListState,
    focus: Focus,
    preview_scroll: usize,
    preview_height: usize,
    logs: Vec<LogEntry>,
    should_quit: bool,
}

/// Launch the TUI. `engine` must already be configured with
/// `variable_files = base_vars + initial_set`.
pub fn run(engine: Thempl, base_vars: Vec<String>, initial_set: Option<String>) -> Result<()> {
    let mut terminal = ratatui::init();
    let result = (|| -> Result<()> {
        let mut app = App::new(engine, base_vars, initial_set)?;
        app.run(&mut terminal)
    })();
    ratatui::restore();
    result
}

impl App {
    fn new(engine: Thempl, base_vars: Vec<String>, initial_set: Option<String>) -> Result<Self> {
        let var_sets = engine.var_sets().unwrap_or_default();
        let outcomes = engine.render_all();
        let mut app = App {
            engine,
            base_vars,
            var_sets,
            active_set: initial_set,
            outcomes,
            set_idx: 0,
            tpl_idx: 0,
            set_state: ListState::default(),
            tpl_state: ListState::default(),
            focus: Focus::Sets,
            preview_scroll: 0,
            preview_height: 10,
            logs: Vec::new(),
            should_quit: false,
        };
        app.emit_warnings();
        app.log(
            LogLevel::Info,
            format!(
                "Ready: {} variable sets, {} templates",
                app.var_sets.len(),
                app.outcomes.len()
            ),
        );
        if let Some(active) = &app.active_set {
            app.log(LogLevel::Info, format!("Active set: {active}"));
        }
        Ok(app)
    }

    // -- logging -----------------------------------------------------------

    fn log(&mut self, level: LogLevel, text: impl Into<String>) {
        self.logs.push(LogEntry {
            level,
            text: sanitize_text(&text.into()),
        });
        if self.logs.len() > 500 {
            self.logs.drain(..self.logs.len() - 500);
        }
    }

    fn emit_warnings(&mut self) {
        let warnings = self.engine.warnings.clone();
        for warning in warnings {
            self.log(LogLevel::Warn, warning);
        }
    }

    // -- state mutations ---------------------------------------------------

    fn clamp_selection(&mut self) {
        if self.var_sets.is_empty() {
            self.set_idx = 0;
        } else {
            self.set_idx = self.set_idx.min(self.var_sets.len() - 1);
        }
        if self.outcomes.is_empty() {
            self.tpl_idx = 0;
        } else {
            self.tpl_idx = self.tpl_idx.min(self.outcomes.len() - 1);
        }
    }

    fn refresh_outcomes(&mut self) {
        self.outcomes = self.engine.render_all();
        self.clamp_selection();
    }

    /// Rebuild the engine with the current active set. Returns false (and
    /// logs the error) if refreshing fails.
    fn apply_active_set(&mut self) -> bool {
        self.engine.variable_files = self.base_vars.clone();
        if let Some(active) = &self.active_set {
            self.engine.variable_files.push(active.clone());
        }
        match self.engine.refresh() {
            Ok(()) => {
                self.refresh_outcomes();
                self.emit_warnings();
                true
            }
            Err(e) => {
                self.log(LogLevel::Error, format!("{e:#}"));
                false
            }
        }
    }

    fn toggle_set(&mut self) {
        let Some(name) = self.var_sets.get(self.set_idx).cloned() else {
            return;
        };
        let old_active = self.active_set.clone();
        let deactivating = self.active_set.as_deref() == Some(name.as_str());
        if deactivating {
            self.active_set = None;
        } else {
            // Single selection: activating a set replaces the previous one.
            self.active_set = Some(name.clone());
        }
        if self.apply_active_set() {
            if deactivating {
                self.log(LogLevel::Info, format!("Deactivated set \"{name}\""));
            } else {
                self.log(LogLevel::Info, format!("Activated set \"{name}\""));
            }
            self.preview_scroll = 0;
        } else {
            self.log(
                LogLevel::Error,
                format!("Could not activate set \"{name}\""),
            );
            self.active_set = old_active;
            let _ = self.apply_active_set();
        }
    }

    fn reload(&mut self) {
        match self.engine.var_sets() {
            Ok(sets) => {
                self.var_sets = sets;
                if let Some(active) = &self.active_set {
                    if !self.var_sets.contains(active) {
                        self.active_set = None;
                    }
                }
            }
            Err(e) => self.log(LogLevel::Error, format!("{e:#}")),
        }
        if self.apply_active_set() {
            self.clamp_selection();
            self.log(LogLevel::Info, "Reloaded variable sets and templates");
        }
    }

    fn render_templates(&mut self) {
        let messages = render_and_write_messages(&self.engine, &self.outcomes);
        let written = messages.iter().filter(|(ok, _)| *ok).count();
        let failed = messages.len() - written;
        for (ok, message) in messages {
            self.log(
                if ok { LogLevel::Info } else { LogLevel::Error },
                message,
            );
        }
        self.log(
            LogLevel::Event,
            format!("Render: {written} written, {failed} failed"),
        );
    }

    // -- input -------------------------------------------------------------

    fn move_selection(&mut self, delta: i32) {
        match self.focus {
            Focus::Sets => {
                if !self.var_sets.is_empty() {
                    let len = self.var_sets.len() as i32;
                    self.set_idx = ((self.set_idx as i32 + delta).rem_euclid(len)) as usize;
                }
            }
            Focus::Templates => {
                if !self.outcomes.is_empty() {
                    let len = self.outcomes.len() as i32;
                    self.tpl_idx = ((self.tpl_idx as i32 + delta).rem_euclid(len)) as usize;
                    self.preview_scroll = 0;
                }
            }
            Focus::Preview => self.scroll_preview(delta as isize),
        }
    }

    fn scroll_preview(&mut self, delta: isize) {
        self.preview_scroll = (self.preview_scroll as isize + delta).max(0) as usize;
    }

    fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return;
        }
        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Tab => self.focus = self.focus.next(),
            KeyCode::BackTab => self.focus = self.focus.prev(),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::PageDown => self.scroll_preview(10),
            KeyCode::PageUp => self.scroll_preview(-10),
            KeyCode::Home if self.focus == Focus::Preview => self.preview_scroll = 0,
            KeyCode::End if self.focus == Focus::Preview => self.preview_scroll = usize::MAX / 2,
            KeyCode::Char(' ') => {
                if self.focus == Focus::Sets {
                    self.toggle_set();
                }
            }
            KeyCode::Char('R') => self.render_templates(),
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.render_templates()
            }
            KeyCode::Char('r') => self.reload(),
            _ => {}
        }
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        loop {
            terminal.draw(|frame| self.draw(frame))?;
            if event::poll(Duration::from_millis(100))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press {
                        self.on_key(key);
                    }
                }
            }
            if self.should_quit {
                break;
            }
        }
        Ok(())
    }

    // -- rendering ---------------------------------------------------------

    fn draw(&mut self, frame: &mut Frame) {
        let area = frame.area();
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(6),
                Constraint::Length(7),
                Constraint::Length(1),
            ])
            .split(area);

        self.draw_header(frame, chunks[0]);

        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(26),
                Constraint::Percentage(28),
                Constraint::Min(30),
            ])
            .split(chunks[1]);

        self.draw_sets(frame, columns[0]);
        self.draw_templates(frame, columns[1]);
        self.draw_preview(frame, columns[2]);
        self.draw_logs(frame, chunks[2]);
        self.draw_help(frame, chunks[3]);
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let sets_badge = Span::styled(
            format!(
                " sets:{}/{} ",
                usize::from(self.active_set.is_some()),
                self.var_sets.len()
            ),
            Style::default().fg(Color::Gray).bg(Color::DarkGray),
        );
        let line = Line::from(vec![
            Span::styled(
                " thempl ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Jinja2 + YAML config templater  ",
                Style::default().fg(Color::DarkGray),
            ),
            sets_badge,
        ]);
        frame.render_widget(Paragraph::new(line), area);
    }

    fn draw_sets(&mut self, frame: &mut Frame, area: Rect) {
        let focused = self.focus == Focus::Sets;
        let title = format!(" Variable sets ({}) ", self.var_sets.len());
        let block = Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(border_style(focused));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        if self.var_sets.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "No variable sets found",
                    Style::default().fg(Color::DarkGray),
                ))
                .wrap(Wrap { trim: false }),
                inner,
            );
            return;
        }

        let items: Vec<ListItem> = self
            .var_sets
            .iter()
            .map(|name| {
                let selected = self.active_set.as_deref() == Some(name.as_str());
                let (marker, mark_style) = if selected {
                    (
                        "[x]".to_string(),
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    )
                } else {
                    ("[ ]".to_string(), Style::default().fg(Color::DarkGray))
                };
                let name_style = if selected {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                ListItem::new(Line::from(vec![
                    Span::styled(marker, mark_style),
                    Span::raw(" "),
                    Span::styled(sanitize_text(name), name_style),
                ]))
            })
            .collect();

        self.set_state.select(Some(self.set_idx));
        let list = List::new(items)
            .highlight_style(
                Style::default()
                    .bg(Color::DarkGray)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("› ");
        frame.render_stateful_widget(list, inner, &mut self.set_state);
    }

    fn draw_templates(&mut self, frame: &mut Frame, area: Rect) {
        let focused = self.focus == Focus::Templates;
        let changed = self
            .outcomes
            .iter()
            .filter(|o| o.status() != TemplateStatus::Unchanged)
            .count();
        let title = format!(" Templates ({changed} changed / {}) ", self.outcomes.len());
        let block = Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(border_style(focused));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        if self.outcomes.is_empty() {
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "No templates found",
                    Style::default().fg(Color::DarkGray),
                ))
                .wrap(Wrap { trim: false }),
                inner,
            );
            return;
        }

        let items: Vec<ListItem> = self
            .outcomes
            .iter()
            .map(|outcome| {
                let (icon, color) = match outcome.status() {
                    TemplateStatus::Unchanged => ("=", Color::Green),
                    TemplateStatus::Modified => ("~", Color::Yellow),
                    TemplateStatus::New => ("+", Color::Cyan),
                    TemplateStatus::Error => ("!", Color::Red),
                };
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("{icon} "),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(sanitize_text(&outcome.entry().name)),
                ]))
            })
            .collect();

        self.tpl_state.select(Some(self.tpl_idx));
        let list = List::new(items)
            .highlight_style(
                Style::default()
                    .bg(Color::DarkGray)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("› ");
        frame.render_stateful_widget(list, inner, &mut self.tpl_state);
    }

    fn compute_preview(&self) -> Preview {
        let Some(outcome) = self.outcomes.get(self.tpl_idx) else {
            return Preview::Empty;
        };
        let name = sanitize_text(&outcome.entry().name);
        match outcome {
            Outcome::Err { error, .. } => Preview::Error {
                name,
                error: error.clone(),
            },
            Outcome::Ok(rendered) => {
                let (lines, changed, _) = diff_lines(&rendered.entry.dest_path, &rendered.content);
                if !changed || lines.is_empty() {
                    Preview::Clean { name }
                } else {
                    Preview::Diff { name, lines }
                }
            }
        }
    }

    fn draw_preview(&mut self, frame: &mut Frame, area: Rect) {
        let focused = self.focus == Focus::Preview;
        let preview = self.compute_preview();

        let inner_height_guess = area.height.saturating_sub(2) as usize;
        let title = match &preview {
            Preview::Empty => " Preview ".to_string(),
            Preview::Error { name, .. } => format!(" {name} — render error "),
            Preview::Clean { name } => format!(" {name} — no changes "),
            Preview::Diff { name, lines } => {
                if lines.len() > inner_height_guess {
                    format!(" {name} [{}/{}] ", self.preview_scroll + 1, lines.len())
                } else {
                    format!(" {name} ")
                }
            }
        };

        let block = Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(border_style(focused));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let height = inner.height as usize;
        self.preview_height = height;

        match preview {
            Preview::Empty => {
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        "No template selected",
                        Style::default().fg(Color::DarkGray),
                    )),
                    inner,
                );
            }
            Preview::Error { error, .. } => {
                self.preview_scroll = 0;
                let mut lines = vec![
                    Line::from(Span::styled(
                        "Render error",
                        Style::default()
                            .fg(Color::Red)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Line::from(""),
                ];
                for l in error.lines() {
                    lines.push(Line::from(Span::styled(
                        sanitize_text(l),
                        Style::default().fg(Color::Red),
                    )));
                }
                frame.render_widget(
                    Paragraph::new(lines).wrap(Wrap { trim: false }),
                    inner,
                );
            }
            Preview::Clean { .. } => {
                self.preview_scroll = 0;
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        "✓ up to date — no changes",
                        Style::default().fg(Color::Green),
                    )))
                    .wrap(Wrap { trim: false }),
                    inner,
                );
            }
            Preview::Diff { lines, .. } => {
                let max_scroll = lines.len().saturating_sub(height);
                if self.preview_scroll > max_scroll {
                    self.preview_scroll = max_scroll;
                }
                let visible: Vec<Line> = lines
                    .iter()
                    .skip(self.preview_scroll)
                    .take(height.max(1))
                    .map(diff_line_to_line)
                    .collect();
                frame.render_widget(Paragraph::new(visible), inner);
            }
        }
    }

    fn draw_logs(&self, frame: &mut Frame, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(" Log ")
            .border_style(border_style(false));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let height = inner.height as usize;
        if height == 0 {
            return;
        }
        let skip = self.logs.len().saturating_sub(height);
        let lines: Vec<Line> = self
            .logs
            .iter()
            .skip(skip)
            .map(|entry| {
                let (label, color) = match entry.level {
                    LogLevel::Info => ("INFO ", Color::Green),
                    LogLevel::Warn => ("WARN ", Color::Yellow),
                    LogLevel::Error => ("ERROR", Color::Red),
                    LogLevel::Event => ("EVENT", Color::Cyan),
                };
                Line::from(vec![
                    Span::styled(
                        format!("{label} "),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(entry.text.clone()),
                ])
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), inner);
    }

    fn draw_help(&self, frame: &mut Frame, area: Rect) {
        let help = " [Tab] pane · [↑↓/jk] move · [Space] select set · [R] render · [r] reload · [q] quit";
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                help,
                Style::default().fg(Color::DarkGray),
            ))),
            area,
        );
    }
}

const TAB_WIDTH: usize = 4;

/// Make arbitrary text safe to place into a single TUI line.
///
/// `ratatui::Paragraph` copies graphemes straight into the cell buffer without
/// filtering control characters, and the terminal then interprets them: `\t`
/// jumps to the next tab stop and `\r` moves the cursor to column 0, which
/// makes text overlap and become unreadable. Expand tabs to spaces, drop
/// carriage returns, and replace other control characters / newlines with
/// spaces.
fn sanitize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut col = 0usize;
    for ch in text.chars() {
        match ch {
            '\t' => {
                let spaces = TAB_WIDTH - (col % TAB_WIDTH);
                for _ in 0..spaces {
                    out.push(' ');
                }
                col += spaces;
            }
            '\r' => {}
            '\n' => {
                out.push(' ');
                col += 1;
            }
            c if c.is_control() => {
                out.push(' ');
                col += 1;
            }
            c => {
                out.push(c);
                col += UnicodeWidthChar::width(c).unwrap_or(0);
            }
        }
    }
    out
}

fn border_style(focused: bool) -> Style {
    if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

fn diff_line_to_line(line: &DiffLine) -> Line<'static> {
    let style = match line.kind {
        DiffKind::Header => Style::default().add_modifier(Modifier::BOLD),
        DiffKind::Add => Style::default().fg(Color::Green),
        DiffKind::Del => Style::default().fg(Color::Red),
        DiffKind::Context => Style::default(),
        DiffKind::Notice => Style::default().fg(Color::Yellow),
    };
    Line::from(Span::styled(sanitize_text(&line.text), style))
}

#[cfg(test)]
mod tests {
    use super::sanitize_text;

    #[test]
    fn sanitize_expands_tabs_and_removes_control_chars() {
        // Tabs expand to the next 4-column tab stop.
        assert_eq!(sanitize_text("\tfoo"), "    foo");
        assert_eq!(sanitize_text("a\tb"), "a   b");
        assert_eq!(sanitize_text("ab\tc"), "ab  c");
        assert_eq!(sanitize_text("abc\td"), "abc d");

        // CRLF / lone CR are dropped, newlines become spaces.
        assert_eq!(sanitize_text("line\r\nnext"), "line next");
        assert_eq!(sanitize_text("a\rb"), "ab");
        assert_eq!(sanitize_text("a\nb"), "a b");

        // Other control characters (e.g. ESC sequences) are neutralised.
        assert_eq!(sanitize_text("a\x1b[31mb"), "a [31mb");
        assert_eq!(sanitize_text("a\x07b"), "a b");

        // Display width is taken into account for tab stops.
        assert_eq!(sanitize_text("\tя\tz"), "    я   z");
        assert_eq!(sanitize_text("日本\tx"), "日本    x");
    }
}
