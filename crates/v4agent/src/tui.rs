use std::io;
use std::path::PathBuf;

use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph, Wrap};
use ratatui::Terminal;

use crate::doctor::{run_doctor, DoctorOptions, DoctorReport};
use crate::setup::{
    count_v4z_archives, discover_workbenches, plan_and_apply_setup, DiscoveredWorkbench,
    HardwareProfile, PlannedChange, SetupOptions, WorkbenchKind,
};

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen)?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

enum WizardStep {
    ArchiveDir,
    Workbenches,
    Preview,
    Done,
}

struct WizardState {
    step: WizardStep,
    hardware: HardwareProfile,
    binary_path: PathBuf,
    archive_input: String,
    workbenches: Vec<DiscoveredWorkbench>,
    selected: Vec<bool>,
    cursor: usize,
    previews: Vec<PlannedChange>,
    doctor: Option<DoctorReport>,
    error: Option<String>,
}

impl WizardState {
    fn new(
        binary_path: PathBuf,
        initial_archive_dir: Option<PathBuf>,
    ) -> Result<Self, String> {
        let workbenches = discover_workbenches(None)?;
        let selected: Vec<bool> = workbenches
            .iter()
            .map(|w| w.detected || w.already_configured)
            .collect();
        let archive_input = initial_archive_dir
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        Ok(Self {
            step: WizardStep::ArchiveDir,
            hardware: HardwareProfile::detect(),
            binary_path,
            archive_input,
            workbenches,
            selected,
            cursor: 0,
            previews: Vec::new(),
            doctor: None,
            error: None,
        })
    }

    fn archive_dir_opt(&self) -> Option<PathBuf> {
        let trimmed = self.archive_input.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }

    fn chosen_kinds(&self) -> Vec<WorkbenchKind> {
        self.workbenches
            .iter()
            .zip(self.selected.iter())
            .filter_map(|(w, on)| if *on { Some(w.kind) } else { None })
            .collect()
    }

    fn build_preview(&mut self) {
        self.error = None;
        let opts = SetupOptions {
            binary_path: self.binary_path.clone(),
            archive_dir: self.archive_dir_opt(),
            workbenches: self.chosen_kinds(),
            dry_run: true,
            home_override: None,
        };
        match plan_and_apply_setup(&opts) {
            Ok(report) => self.previews = report.changes,
            Err(err) => self.error = Some(err),
        }
    }

    fn apply_and_check(&mut self) {
        self.error = None;
        let archive_dir = self.archive_dir_opt();
        let opts = SetupOptions {
            binary_path: self.binary_path.clone(),
            archive_dir: archive_dir.clone(),
            workbenches: self.chosen_kinds(),
            dry_run: false,
            home_override: None,
        };
        match plan_and_apply_setup(&opts) {
            Ok(report) => {
                self.previews = report.changes;
                self.doctor = Some(run_doctor(&DoctorOptions {
                    archive_dir,
                    home_override: None,
                }));
                self.step = WizardStep::Done;
            }
            Err(err) => self.error = Some(err),
        }
    }
}

pub fn run_setup_tui(
    binary_path: PathBuf,
    initial_archive_dir: Option<PathBuf>,
) -> Result<(), String> {
    let mut state = WizardState::new(binary_path, initial_archive_dir)?;
    let _guard = TerminalGuard::enter().map_err(|e| format!("failed to enter TUI: {e}"))?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend).map_err(|e| format!("failed to init terminal: {e}"))?;

    loop {
        terminal
            .draw(|frame| draw_wizard(frame, &state))
            .map_err(|e| format!("TUI draw error: {e}"))?;

        if let Event::Key(key) = event::read().map_err(|e| format!("TUI input error: {e}"))? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match state.step {
                WizardStep::ArchiveDir => match key.code {
                    KeyCode::Esc => break,
                    KeyCode::Enter => state.step = WizardStep::Workbenches,
                    KeyCode::Backspace => {
                        state.archive_input.pop();
                    }
                    KeyCode::Char(c) => state.archive_input.push(c),
                    _ => {}
                },
                WizardStep::Workbenches => match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('b') => state.step = WizardStep::ArchiveDir,
                    KeyCode::Up => {
                        if state.cursor > 0 {
                            state.cursor -= 1;
                        }
                    }
                    KeyCode::Down => {
                        if state.cursor + 1 < state.workbenches.len() {
                            state.cursor += 1;
                        }
                    }
                    KeyCode::Char(' ') => {
                        if let Some(s) = state.selected.get_mut(state.cursor) {
                            *s = !*s;
                        }
                    }
                    KeyCode::Char('a') => {
                        for (s, w) in state.selected.iter_mut().zip(state.workbenches.iter()) {
                            *s = w.detected || w.already_configured;
                        }
                    }
                    KeyCode::Enter => {
                        state.build_preview();
                        state.step = WizardStep::Preview;
                    }
                    _ => {}
                },
                WizardStep::Preview => match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Char('b') => state.step = WizardStep::Workbenches,
                    KeyCode::Enter => state.apply_and_check(),
                    _ => {}
                },
                WizardStep::Done => match key.code {
                    KeyCode::Enter | KeyCode::Char('q') | KeyCode::Esc => break,
                    _ => {}
                },
            }
        }
    }

    Ok(())
}

fn draw_wizard(frame: &mut ratatui::Frame<'_>, state: &WizardState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(3),
        ])
        .split(frame.area());

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            format!(" v4agent v{} Setup ", env!("CARGO_PKG_VERSION")),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "| {}/{} ({} cores) | {} | profile: {}",
            state.hardware.os,
            state.hardware.arch,
            state.hardware.cpu_cores,
            state.hardware.accelerator,
            state.hardware.recommended_profile
        )),
    ]))
    .block(Block::default().borders(Borders::ALL).title("Hardware"));
    frame.render_widget(header, chunks[0]);

    match state.step {
        WizardStep::ArchiveDir => {
            let status = match state.archive_dir_opt() {
                None => "Optional: leave empty or type path to your .v4z directory".to_string(),
                Some(p) if p.is_dir() => {
                    format!("Found directory with {} .v4z archive(s)", count_v4z_archives(&p))
                }
                Some(p) => format!("Directory does not exist yet: {}", p.display()),
            };
            let body = Paragraph::new(vec![
                Line::from(format!("Binary: {}", state.binary_path.display())),
                Line::from(""),
                Line::from(Span::styled(
                    format!("> {}", state.archive_input),
                    Style::default().fg(Color::Yellow),
                )),
                Line::from(""),
                Line::from(status),
            ])
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("Step 1/4: Archive Directory (--archive-dir)"),
            )
            .wrap(Wrap { trim: false });
            frame.render_widget(body, chunks[1]);
        }
        WizardStep::Workbenches => {
            let items: Vec<ListItem<'_>> = state
                .workbenches
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    let check = if state.selected[i] { "[x]" } else { "[ ]" };
                    let tag = if w.already_configured {
                        " (configured)"
                    } else if w.detected {
                        " (detected)"
                    } else {
                        ""
                    };
                    let style = if i == state.cursor {
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    };
                    ListItem::new(Line::from(Span::styled(
                        format!("{check} {}{} -> {}", w.label, tag, w.config_path.display()),
                        style,
                    )))
                })
                .collect();
            let list = List::new(items).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("Step 2/4: Select Workbenches"),
            );
            frame.render_widget(list, chunks[1]);
        }
        WizardStep::Preview => {
            let mut lines = Vec::new();
            if let Some(err) = &state.error {
                lines.push(Line::from(Span::styled(
                    format!("Error: {err}"),
                    Style::default().fg(Color::Red),
                )));
            } else if state.previews.is_empty() {
                lines.push(Line::from("No workbenches selected."));
            } else {
                for ch in &state.previews {
                    let action = if ch.created { "CREATE" } else { "UPDATE" };
                    lines.push(Line::from(Span::styled(
                        format!("[{action}] {} -> {}", ch.label, ch.config_path.display()),
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    )));
                    if let Some(bak) = &ch.backup_path {
                        lines.push(Line::from(format!("  backup: {}", bak.display())));
                    }
                    for p in ch.preview.lines().take(6) {
                        lines.push(Line::from(format!("  {p}")));
                    }
                    lines.push(Line::from(""));
                }
            }
            let body = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title("Step 3/4: Preview Changes and Backups"),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(body, chunks[1]);
        }
        WizardStep::Done => {
            let mut lines = vec![Line::from(Span::styled(
                format!("Applied {} configuration file(s).", state.previews.len()),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ))];
            lines.push(Line::from(""));
            if let Some(doc) = &state.doctor {
                for c in &doc.checks {
                    let color = match c.status.as_str() {
                        "ok" => Color::Green,
                        "warn" => Color::Yellow,
                        _ => Color::Red,
                    };
                    lines.push(Line::from(Span::styled(
                        format!("[{}] {}: {}", c.status.to_uppercase(), c.name, c.detail),
                        Style::default().fg(color),
                    )));
                }
            }
            let body = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title("Step 4/4: Complete and Doctor Check"),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(body, chunks[1]);
        }
    }

    let hint = match state.step {
        WizardStep::ArchiveDir => "Type path | Backspace delete | Enter next | Esc cancel",
        WizardStep::Workbenches => {
            "Up/Down move | Space toggle | a detected | Enter preview | b back | q cancel"
        }
        WizardStep::Preview => "Enter apply and run doctor | b back | q cancel",
        WizardStep::Done => "Enter or q to exit",
    };
    let footer = Paragraph::new(hint).block(Block::default().borders(Borders::ALL).title("Keys"));
    frame.render_widget(footer, chunks[2]);
}
