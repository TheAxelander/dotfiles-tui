//! ratatui screens: select, confirm, result.

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::Env;
use crate::apply::{Outcome, Report, Session};
use crate::manifest::Package;
use crate::plan::{Action, State, Status, show};

struct Row {
    package: Package,
    state: State,
    wanted: bool,
}

impl Row {
    fn action(&self) -> Option<Action> {
        Action::new(self.state.status, self.wanted)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Select,
    Confirm,
    Running,
    Result,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Continue,
    Apply,
    Quit,
}

pub struct App {
    rows: Vec<Row>,
    selected: usize,
    screen: Screen,
    scroll: u16,
    /// Highest useful scroll position, known after drawing.
    max_scroll: u16,
    /// Number of actions in the current run.
    total: usize,
    reports: Vec<Report>,
}

/// Runs the UI until the user leaves it. Returns what was done, empty if nothing.
pub fn run(env: &Env, packages: Vec<Package>) -> Result<Vec<Report>> {
    let mut app = App::new(env, packages);
    // ratatui::run restores the terminal on return and on panic.
    ratatui::run(|terminal| app.event_loop(terminal, env))?;
    Ok(app.reports)
}

impl App {
    pub fn new(env: &Env, packages: Vec<Package>) -> Self {
        let rows = packages
            .into_iter()
            .map(|package| {
                let state = State::inspect(env, &package);
                let wanted = state.status.is_present();
                Row {
                    package,
                    state,
                    wanted,
                }
            })
            .collect();
        Self {
            rows,
            selected: 0,
            screen: Screen::Select,
            scroll: 0,
            max_scroll: 0,
            total: 0,
            reports: Vec::new(),
        }
    }

    fn event_loop(&mut self, terminal: &mut DefaultTerminal, env: &Env) -> Result<()> {
        loop {
            terminal.draw(|frame| self.draw(frame))?;
            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match self.handle_key(key) {
                Step::Continue => {}
                Step::Quit => return Ok(()),
                Step::Apply => self.apply(env, |app| {
                    terminal.draw(|frame| app.draw(frame))?;
                    Ok(())
                })?,
            }
        }
    }

    /// Runs all actions and calls `progress` before each one.
    fn apply(
        &mut self,
        env: &Env,
        mut progress: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let actions = self.actions();
        self.total = actions.len();
        self.show(Screen::Running);
        let mut session = Session::new(env);
        for (row, action) in actions {
            progress(self)?;
            let report = session.run(&self.rows[row].package, action);
            self.reports.push(report);
        }
        self.show(Screen::Result);
        Ok(())
    }

    /// Rows with something to do. Unstows come first.
    fn actions(&self) -> Vec<(usize, Action)> {
        let mut actions: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| Some((index, row.action()?)))
            .collect();
        actions.sort_by_key(|(_, action)| *action != Action::Unstow);
        actions
    }

    fn show(&mut self, screen: Screen) {
        self.screen = screen;
        self.scroll = 0;
    }

    fn handle_key(&mut self, key: KeyEvent) -> Step {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return match key.code {
                KeyCode::Char('c') => Step::Quit,
                _ => Step::Continue,
            };
        }
        match self.screen {
            Screen::Select => self.handle_select_key(key.code),
            Screen::Confirm => match key.code {
                KeyCode::Enter | KeyCode::Char('y') if !self.actions().is_empty() => Step::Apply,
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('n' | 'b') => {
                    self.show(Screen::Select);
                    Step::Continue
                }
                KeyCode::Char('q') => Step::Quit,
                code => self.handle_scroll_key(code),
            },
            Screen::Running => Step::Continue,
            Screen::Result => match key.code {
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => Step::Quit,
                code => self.handle_scroll_key(code),
            },
        }
    }

    fn handle_select_key(&mut self, code: KeyCode) -> Step {
        let last = self.rows.len().saturating_sub(1);
        match code {
            KeyCode::Down | KeyCode::Char('j') => self.selected = (self.selected + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Home | KeyCode::Char('g') => self.selected = 0,
            KeyCode::End | KeyCode::Char('G') => self.selected = last,
            KeyCode::Char(' ') => {
                if let Some(row) = self.rows.get_mut(self.selected) {
                    row.wanted = !row.wanted;
                }
            }
            KeyCode::Char('a') => self.rows.iter_mut().for_each(|row| row.wanted = true),
            KeyCode::Char('r') => {
                for row in &mut self.rows {
                    row.wanted = row.state.status.is_present();
                }
            }
            KeyCode::Enter => self.show(Screen::Confirm),
            KeyCode::Esc | KeyCode::Char('q') => return Step::Quit,
            _ => {}
        }
        Step::Continue
    }

    fn handle_scroll_key(&mut self, code: KeyCode) -> Step {
        match code {
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll = (self.scroll + 1).min(self.max_scroll);
            }
            KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            _ => {}
        }
        Step::Continue
    }

    fn draw(&mut self, frame: &mut Frame) {
        let [body, help] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(frame.area());
        let keys = match self.screen {
            Screen::Select => {
                self.draw_select(frame, body);
                " space toggle  a all  r reset  enter continue  q quit"
            }
            Screen::Confirm if self.actions().is_empty() => {
                self.draw_text(frame, body, " Confirm ", vec!["Nothing to do.".into()]);
                " enter back  q quit"
            }
            Screen::Confirm => {
                let lines = self.confirm_lines();
                self.draw_text(frame, body, " Confirm ", lines);
                " enter apply  esc back  j/k scroll  q quit"
            }
            Screen::Running => {
                let title = format!(" Working {}/{} ", self.reports.len() + 1, self.total);
                let lines = self.report_lines();
                self.draw_text(frame, body, &title, lines);
                ""
            }
            Screen::Result => {
                let lines = self.report_lines();
                self.draw_text(frame, body, " Result ", lines);
                " j/k scroll  enter close"
            }
        };
        frame.render_widget(Line::from(keys).dim(), help);
    }

    fn draw_select(&self, frame: &mut Frame, area: Rect) {
        // Side by side if there is room, otherwise stacked.
        let [list_area, details_area] = if area.width >= 90 {
            Layout::horizontal([Constraint::Length(48), Constraint::Min(0)]).areas(area)
        } else {
            let height = u16::try_from(self.rows.len()).unwrap_or(u16::MAX);
            Layout::vertical([
                Constraint::Max(height.saturating_add(2)),
                Constraint::Min(6),
            ])
            .areas(area)
        };

        let items = self.rows.iter().map(|row| {
            let checkbox = if row.wanted { "[x]" } else { "[ ]" };
            let action = row.action();
            ListItem::new(Line::from(vec![
                Span::raw(format!("{checkbox} {:<14}", row.package.name)),
                Span::styled(
                    format!("{:<12}", row.state.status.label()),
                    status_style(row.state.status),
                ),
                Span::styled(
                    action.map_or(String::new(), |action| format!("→ {}", action.label())),
                    action.map_or(Style::new(), action_style),
                ),
            ]))
        });
        let list = List::new(items)
            .block(Block::bordered().title(" Dotfiles "))
            .highlight_symbol("> ")
            .highlight_style(Modifier::BOLD);
        let mut state = ListState::default().with_selected(Some(self.selected));
        frame.render_stateful_widget(list, list_area, &mut state);

        let Some(row) = self.rows.get(self.selected) else {
            return;
        };
        let details = Paragraph::new(details_lines(row))
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(format!(" {} ", row.package.name)));
        frame.render_widget(details, details_area);
    }

    fn draw_text(&mut self, frame: &mut Frame, area: Rect, title: &str, lines: Vec<Line<'static>>) {
        let inner_height = area.height.saturating_sub(2);
        // Wrap by hand, so that the number of lines and with it the end of scrolling is known.
        let lines = wrap_lines(lines, usize::from(area.width.saturating_sub(2)));
        let count = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        self.max_scroll = count.saturating_sub(inner_height);
        self.scroll = self.scroll.min(self.max_scroll);
        let mut block = Block::bordered().title(title.to_owned());
        if self.scroll < self.max_scroll {
            block = block.title_bottom(Line::from(" more below ").right_aligned());
        }
        let text = Paragraph::new(lines).scroll((self.scroll, 0)).block(block);
        frame.render_widget(text, area);
    }

    fn confirm_lines(&self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for (index, action) in self.actions() {
            let row = &self.rows[index];
            lines.push(Line::from(vec![
                Span::styled(format!("{:<8}", action.label()), action_style(action)),
                Span::raw(row.package.name.clone()).bold(),
            ]));
            for step in row.state.steps(action, &row.package) {
                lines.push(Line::from(format!("        {step}")));
            }
        }
        lines
    }

    fn report_lines(&self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for report in &self.reports {
            let color = match report.outcome {
                Outcome::Changed => Color::Green,
                Outcome::Unchanged => Color::DarkGray,
                Outcome::Failed => Color::Red,
            };
            lines.push(Line::from(vec![
                Span::raw(format!("{:<14}", report.package)).bold(),
                Span::raw(report.outcome.label()).fg(color),
            ]));
            for line in report.notes.iter().flat_map(|note| note.lines()) {
                lines.push(Line::from(format!("  {line}")));
            }
        }
        lines
    }
}

fn details_lines(row: &Row) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(row.package.description.clone())];
    let mut section = |title: &str, color: Color, items: Vec<String>| {
        if !items.is_empty() {
            lines.push(Line::default());
            lines.push(Line::from(title.to_owned()).fg(color).bold());
            lines.extend(
                items
                    .into_iter()
                    .map(|item| Line::from(format!("  {item}"))),
            );
        }
    };
    let paths = |paths: &[std::path::PathBuf]| paths.iter().map(|path| show(path)).collect();
    if let Some(reason) = &row.state.blocked {
        section("Cannot be stowed", Color::Red, vec![reason.clone()]);
    }
    section(
        "Backed up when stowing",
        Color::Yellow,
        paths(&row.state.conflicts),
    );
    section("Links", Color::Cyan, paths(&row.package.links));
    let generated: Vec<_> = row
        .package
        .generated
        .iter()
        .map(|f| f.path.clone())
        .collect();
    section("Written", Color::Cyan, paths(&generated));
    lines
}

/// Breaks long lines at the given width. Continuation lines keep the indentation.
fn wrap_lines(lines: Vec<Line<'static>>, width: usize) -> Vec<Line<'static>> {
    let mut wrapped = Vec::new();
    for line in lines {
        // Only plain text gets long; headings have several styled spans.
        if line.width() <= width || line.spans.len() != 1 || width < 20 {
            wrapped.push(line);
            continue;
        }
        let text = line.to_string();
        let indent = text.len() - text.trim_start().len();
        let mut current = String::new();
        for word in text.trim_start().split(' ') {
            let mut word: Vec<char> = word.chars().collect();
            let used = current.chars().count();
            if used > 0 && indent + used + 1 + word.len() <= width {
                current.push(' ');
            } else if used > 0 {
                wrapped.push(Line::from(format!("{:indent$}{current}", "")));
                current.clear();
            }
            while indent + word.len() > width {
                let rest = word.split_off(width - indent);
                let part: String = word.iter().collect();
                wrapped.push(Line::from(format!("{:indent$}{part}", "")));
                word = rest;
            }
            current.extend(word);
        }
        wrapped.push(Line::from(format!("{:indent$}{current}", "")));
    }
    wrapped
}

fn status_style(status: Status) -> Style {
    Style::new().fg(match status {
        Status::Stowed => Color::Green,
        Status::Partial => Color::Yellow,
        Status::NotStowed => Color::DarkGray,
        Status::Conflict => Color::Red,
    })
}

fn action_style(action: Action) -> Style {
    match action {
        Action::Stow => Style::new().fg(Color::Green),
        Action::Restow => Style::new().fg(Color::Blue),
        Action::Unstow => Style::new().fg(Color::Red).bold(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn app() -> App {
        let row = |name: &str, status| Row {
            package: Package {
                name: name.into(),
                description: format!("{name} config"),
                private_dirs: vec![],
                generated: vec![],
                links: vec![PathBuf::from(format!(".config/{name}"))],
            },
            state: State {
                status,
                conflicts: match status {
                    Status::Conflict => vec![PathBuf::from(format!(".config/{name}"))],
                    _ => vec![],
                },
                to_write: vec![],
                foreign_parents: vec![],
                blocked: None,
            },
            wanted: status.is_present(),
        };
        App {
            rows: vec![
                row("git", Status::Conflict),
                row("kitty", Status::NotStowed),
                row("ssh", Status::Partial),
                row("zsh", Status::Stowed),
            ],
            selected: 0,
            screen: Screen::Select,
            scroll: 0,
            max_scroll: 0,
            total: 0,
            reports: vec![],
        }
    }

    fn press(app: &mut App, keys: &str) -> Step {
        let mut step = Step::Continue;
        for key in keys.chars() {
            let code = match key {
                '\n' => KeyCode::Enter,
                '\x1b' => KeyCode::Esc,
                other => KeyCode::Char(other),
            };
            step = app.handle_key(code.into());
        }
        step
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal.backend().to_string()
    }

    fn line<'a>(screen: &'a str, text: &str) -> &'a str {
        let found = screen.lines().find(|line| line.contains(text));
        found.unwrap_or_else(|| panic!("'{text}' not found in:\n{screen}"))
    }

    #[test]
    fn checkbox_starts_with_current_state() {
        let screen = screen(&mut app(), 100, 20);
        let expected = [
            ("[ ] git", "conflict", None),
            ("[ ] kitty", "not stowed", None),
            ("[x] ssh", "partial", Some("→ re-stow")),
            ("[x] zsh", "stowed", Some("→ re-stow")),
        ];
        for (name, status, action) in expected {
            let line = line(&screen, name);
            assert!(line.contains(status), "{line}");
            assert_eq!(line.contains('→'), action.is_some(), "{line}");
            assert!(line.contains(action.unwrap_or("")), "{line}");
        }
    }

    #[test]
    fn toggling_changes_the_action() {
        let mut app = app();
        press(&mut app, " jjj ");
        let shown = screen(&mut app, 100, 20);
        assert!(line(&shown, "[x] git").contains("→ stow"));
        assert!(line(&shown, "[ ] zsh").contains("→ unstow"));
        // Unstow comes before stow.
        assert_eq!(app.actions()[0], (3, Action::Unstow));

        press(&mut app, "r");
        assert!(!app.rows[0].wanted && app.rows[3].wanted);
        press(&mut app, "a");
        assert!(app.rows.iter().all(|row| row.wanted));
    }

    #[test]
    fn confirm_is_required_before_applying() {
        let mut app = app();
        assert_eq!(press(&mut app, " \n"), Step::Continue);
        let shown = screen(&mut app, 80, 20);
        assert!(shown.contains("back up ~/.config/git"), "{shown}");
        assert_eq!(press(&mut app, "\x1b"), Step::Continue);
        assert_eq!(app.screen, Screen::Select);
        assert_eq!(press(&mut app, "\n\n"), Step::Apply);
    }

    #[test]
    fn nothing_to_do_never_applies() {
        let mut app = app();
        app.rows.truncate(2);
        assert_eq!(press(&mut app, "\n"), Step::Continue);
        assert!(screen(&mut app, 80, 20).contains("Nothing to do."));
        assert_eq!(press(&mut app, "\n"), Step::Continue);
        assert_eq!(app.screen, Screen::Select);
    }

    #[test]
    fn long_results_wrap_and_scroll() {
        let mut app = app();
        app.reports = vec![Report {
            package: "git".into(),
            outcome: Outcome::Failed,
            notes: vec![format!("{} END", "word ".repeat(60))],
        }];
        app.show(Screen::Result);
        let shown = screen(&mut app, 40, 8);
        assert!(shown.contains("more below") && !shown.contains("END"));
        press(&mut app, &"j".repeat(50));
        assert!(screen(&mut app, 40, 8).contains("END"));
    }

    #[test]
    fn small_terminals_do_not_panic() {
        for (width, height) in [(1, 1), (10, 3), (30, 10)] {
            let mut app = app();
            screen(&mut app, width, height);
            press(&mut app, "a\n");
            screen(&mut app, width, height);
        }
    }
}
