use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::{Constraint, Layout, Margin, Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::{Component, Ctx, Mouse, Outcome};
use crate::keymap::{Feed, Keymap};
use crate::review::{Shown, View};
use crate::session::Anchor;
use crate::ui::confirm::Confirm;
use crate::ui::diff_view::DiffView;
use crate::ui::help::{self, Help};
use crate::ui::input::Input;
use crate::ui::settings::SettingsPopup;
use crate::ui::sidebar::{Entry, Sidebar};
use crate::ui::{Panes, boxed};

const HELP: &[help::Entry] = &[
    (&["down", "up"], "move"),
    (&["half_page_down", "half_page_up"], "half page down / up"),
    (&["page_down", "page_up"], "page down / up"),
    (&["top", "bottom"], "top / bottom"),
    (
        &["view_center", "view_top", "view_bottom"],
        "cursor row to the middle / top / bottom of the screen",
    ),
    (
        &["next_thread", "prev_thread"],
        "next / previous thread, or search match while searching",
    ),
    (
        &["next_discussion", "prev_discussion"],
        "next / previous thread more than one author wrote in",
    ),
    (
        &["next_unread"],
        "next thread with an agent reply you have not seen",
    ),
    (
        &["prev_file", "next_file"],
        "previous / next file in the diff",
    ),
    (
        &["next_focus", "prev_focus"],
        "cycle focus: commits, files, threads, diff",
    ),
    (
        &["open"],
        "expand fold, follow a thread's link (from a list when several), show the checked commits (or this one) or open a file",
    ),
    (&["check"], "check commits for Enter to show together"),
    (&["select"], "select lines"),
    (
        &["filter"],
        "search the diff; in files, filter them; Enter ends typing",
    ),
    (
        &["cancel"],
        "clear the selection, then the search or filter",
    ),
    (&["comment"], "comment; on a thread, reply"),
    (&["collapse"], "collapse or expand the file"),
    (
        &["edit", "delete"],
        "edit your last unanswered message / delete the last message",
    ),
    (&["settings"], "settings: theme, wrap"),
    (&["help"], "this help"),
    (&["back"], "back to the picker"),
    (&["quit"], "quit"),
];

const HINTS: &[help::Entry] = &[
    (&["comment"], "comment/reply"),
    (&["collapse"], "collapse"),
    (&["edit", "delete"], "edit/delete"),
    (&["next_thread", "prev_thread"], "next thread/match"),
    (&["filter"], "search/filter"),
    (&["select"], "select"),
    (&["prev_file", "next_file"], "file"),
    (&["help"], "help"),
    (&["back"], "picker"),
    (&["quit"], "quit"),
];

pub struct Review {
    commits: Sidebar,
    files: Sidebar,
    threads: Sidebar,
    diff: DiffView,
    focus: usize,
    keymap: Keymap,
    hints: String,
    panes: [Rect; 4],
}

const COMMITS: usize = 0;
const FILES: usize = 1;
const THREADS: usize = 2;
const DIFF: usize = 3;

impl Review {
    pub fn new() -> Review {
        let keymap = Keymap::new("review");
        Review {
            commits: Sidebar::default(),
            files: Sidebar::files(),
            threads: Sidebar::threads(),
            diff: DiffView::default(),
            focus: DIFF,
            hints: help::hints(HINTS, &keymap),
            keymap,
            panes: [Rect::default(); 4],
        }
    }

    fn cycle(&self, step: usize, ctx: &Ctx) -> usize {
        let mut focus = (self.focus + step) % 4;
        if focus == THREADS && self.threads.len(ctx) == 0 {
            focus = (focus + step) % 4;
        }
        focus
    }

    fn open_thread(&mut self, idx: usize, ctx: &mut Ctx) -> Result<()> {
        let anchor = &ctx.review.session().threads[idx].anchor;
        let own = anchor.commit().and_then(|sha| {
            ctx.review
                .views()
                .iter()
                .position(|v| matches!(v, View::Commit(c) if c.sha == *sha))
        });
        let all = (0, ctx.review.views().len().saturating_sub(1));
        let runs = match anchor {
            Anchor::Commit { .. } => vec![own.map(|v| (v, v))],
            _ => vec![Some(all), own.map(|v| (v, v))],
        };
        let mut row = thread_row(idx, ctx);
        for run in runs.into_iter().flatten() {
            if row.is_some() {
                break;
            }
            self.show(run, ctx)?;
            row = thread_row(idx, ctx);
        }
        if let Some(row) = row {
            self.diff.jump(row);
            self.focus = DIFF;
        }
        Ok(())
    }

    fn refocus(&mut self, focus: usize, ctx: &Ctx) {
        if (focus == COMMITS) != (self.focus == COMMITS) {
            self.commits.focus(ctx, self.focus == COMMITS);
        }
    }

    fn show_checked(&mut self, ctx: &mut Ctx) -> Result<()> {
        if let Some(run) = self.commits.checked()
            && run != ctx.review.shown().bounds(ctx.review.views().len())
        {
            self.show(run, ctx)?;
        }
        Ok(())
    }

    fn show(&mut self, run: (usize, usize), ctx: &mut Ctx) -> Result<()> {
        ctx.review.show(Shown::of(run, ctx.review.views().len()))?;
        self.diff = DiffView::default();
        Ok(())
    }
}

impl Panes<Ctx> for Review {
    fn act(&mut self, action: &str, ctx: &mut Ctx) -> Result<Outcome> {
        let focus = self.focus;
        match action {
            "next_focus" => self.focus = self.cycle(1, ctx),
            "prev_focus" => self.focus = self.cycle(3, ctx),
            "next_unread" => {
                self.focus = DIFF;
                if !self.diff.next_unread(ctx) {
                    let unread = ctx.review.unread();
                    let first = ctx
                        .review
                        .session()
                        .threads
                        .iter()
                        .position(|t| unread.contains(&t.id));
                    if let Some(idx) = first {
                        self.open_thread(idx, ctx)?;
                    }
                }
            }
            "help" => return Ok(Outcome::Push(Box::new(Help::new(HELP, &self.keymap)))),
            "settings" => {
                return Ok(Outcome::Push(Box::new(SettingsPopup::new(&ctx.look))));
            }
            "quit" | "back" => {
                ctx.back = action == "back";
                let order = ctx.review.doc.thread_order();
                if ctx.review.session().markdown(&order).is_some() {
                    return Ok(Outcome::Push(Box::new(
                        Confirm::new(
                            "Quit",
                            "save threads waiting on the agent to clipboard?",
                            "y save  n don't save  Esc stay",
                        )
                        .on('y', |ctx: &mut Ctx| {
                            ctx.copy = true;
                            Ok(Outcome::Quit)
                        })
                        .on('n', |_| Ok(Outcome::Quit)),
                    )));
                }
                return Ok(Outcome::Quit);
            }
            _ if self.focus != DIFF => {
                let list = match self.focus {
                    FILES => &mut self.files,
                    THREADS => &mut self.threads,
                    _ => &mut self.commits,
                };
                list.settle();
                match (action, list.entry(ctx)) {
                    ("open", Entry::View(view)) => {
                        let run = self.commits.checked().unwrap_or((view, view));
                        self.show(run, ctx)?;
                        self.focus = DIFF;
                    }
                    ("open", Entry::File(file)) => {
                        self.diff.jump(ctx.review.doc.file_row(file));
                        self.focus = DIFF;
                    }
                    ("open", Entry::Thread(idx)) => self.open_thread(idx, ctx)?,
                    ("comment", entry) => {
                        if let Some(anchor) = entry.anchor(ctx) {
                            let row = match (entry, &anchor) {
                                (Entry::File(file), _) => ctx.review.doc.expand_file(file),
                                (_, Anchor::Commit { commit }) => {
                                    ctx.review.doc.commit_row(commit).unwrap_or(0)
                                }
                                _ => 0,
                            };
                            self.diff
                                .start(row, Input::comment(anchor, ctx.review.session()));
                            self.focus = DIFF;
                        }
                    }
                    _ => list.act(action, ctx),
                }
            }
            _ => return self.diff.act(action, ctx),
        }
        self.refocus(focus, ctx);
        Ok(Outcome::Consumed)
    }

    fn panes(&self) -> &[Rect] {
        &self.panes
    }

    fn focus(&mut self, pane: usize, ctx: &mut Ctx) {
        let focus = self.focus;
        self.focus = pane;
        self.refocus(focus, ctx);
    }

    fn scroll_focused(&mut self, down: bool, _ctx: &mut Ctx) {
        match self.focus {
            COMMITS => self.commits.wheel(down),
            FILES => self.files.wheel(down),
            THREADS => self.threads.wheel(down),
            _ => self.diff.wheel(down),
        }
    }

    fn busy(&self) -> bool {
        self.diff.busy() || self.files.typing()
    }

    fn press(&mut self, pane: usize, y: u16, ctx: &mut Ctx) -> Result<Outcome> {
        match pane {
            COMMITS => self.commits.press(self.panes[COMMITS], y, ctx),
            FILES if self.files.click(self.panes[FILES], y) => return self.act("open", ctx),
            THREADS if self.threads.click(self.panes[THREADS], y) => return self.act("open", ctx),
            DIFF => self.diff.press(y),
            _ => {}
        }
        Ok(Outcome::Consumed)
    }

    fn drag(&mut self, pane: usize, y: u16, ctx: &mut Ctx) {
        match pane {
            COMMITS => self.commits.drag(self.panes[COMMITS], y, ctx),
            DIFF => self.diff.drag(y, ctx.review.doc.len()),
            _ => {}
        }
    }

    fn release(&mut self, pane: usize, ctx: &mut Ctx) -> Result<Outcome> {
        match pane {
            COMMITS if self.commits.release() => self.show_checked(ctx)?,
            DIFF => self.diff.release(),
            _ => {}
        }
        Ok(Outcome::Consumed)
    }
}

impl Component for Review {
    fn handle_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Result<Outcome> {
        if let Some(outcome) = self.diff.modal_key(key, ctx)? {
            return Ok(outcome);
        }
        if self.files.filter_key(key) {
            return Ok(Outcome::Consumed);
        }
        let Feed::Action(action) = self.keymap.feed(key) else {
            return Ok(Outcome::Consumed);
        };
        self.act(action, ctx)
    }

    fn mouse(&mut self, m: Mouse, at: Position, ctx: &mut Ctx) -> Result<Outcome> {
        self.mouse_at(m, at, ctx)
    }

    fn target(&self, at: Position) -> Option<(usize, Option<usize>)> {
        let pane = self.pane_at(at)?;
        let row = match pane {
            COMMITS => self.commits.row_at(self.panes[COMMITS], at.y),
            FILES => self.files.row_at(self.panes[FILES], at.y),
            THREADS => self.threads.row_at(self.panes[THREADS], at.y),
            _ if self.panes[DIFF].inner(Margin::new(1, 1)).contains(at) => self.diff.row_at(at.y),
            _ => None,
        }?;
        Some((pane, Some(row)))
    }

    fn paste(&mut self, text: &str) {
        self.files.paste(text);
        self.diff.paste(text);
    }

    fn render(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx, pointer: Option<Position>) {
        let pointer = pointer.filter(|_| !self.busy());
        let rows = ctx.review.views().len().min(4) as u16;
        let [top, bottom] =
            Layout::vertical([Constraint::Length(rows + 2), Constraint::Fill(1)]).areas(area);
        let [left, right] =
            Layout::horizontal([Constraint::Length(32), Constraint::Fill(1)]).areas(bottom);
        let threads = match self.threads.len(ctx) {
            0 => 0,
            n => (n as u16 + 2).min(left.height / 2),
        };
        let [left, list] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(threads)]).areas(left);
        self.panes = [top, left, list, right];
        if threads > 0 {
            self.threads
                .render(f, list, ctx, self.focus == THREADS, pointer, None);
        }
        self.commits
            .render(f, top, ctx, self.focus == COMMITS, pointer, None);
        self.diff
            .render(f, right.inner(Margin::new(1, 1)), ctx, pointer);
        let file = self.diff.current_file(ctx);
        self.files
            .render(f, left, ctx, self.focus == FILES, pointer, file);
        let search = self.diff.search_title(ctx);
        let stat = stat(ctx, file);
        let room =
            (right.width as usize).saturating_sub(stat.width() + Span::raw(&search).width() + 2);
        let block = boxed(
            Span::styled(
                header(ctx, file, &self.diff.scope(ctx), room) + &search,
                Style::new().add_modifier(Modifier::BOLD),
            ),
            self.focus == DIFF,
            ctx.look.theme,
        )
        .title_top(stat.right_aligned());
        f.render_widget(block, right);
    }

    fn hints(&self) -> Option<&str> {
        Some(&self.hints)
    }

    fn moved(&mut self, moves: &[usize]) {
        self.diff.moved(moves);
    }

    fn sync(&mut self, ctx: &mut Ctx) {
        if let Some(idx) = self.diff.thread_at_cursor(ctx) {
            ctx.review.read(idx);
        }
        if self.focus == THREADS && self.threads.len(ctx) == 0 {
            self.focus = DIFF;
        }
    }
}

fn thread_row(idx: usize, ctx: &mut Ctx) -> Option<usize> {
    let file = ctx
        .review
        .doc
        .file_of(&ctx.review.session().threads[idx].anchor);
    if let Some(file) = file
        && ctx.review.doc.collapsed(file)
    {
        ctx.review.doc.expand_file(file);
    }
    ctx.review.doc.next_thread(0, true, |i| i == idx)
}

fn header(ctx: &Ctx, file: Option<usize>, scope: &[&str], room: usize) -> String {
    let name = match file {
        Some(file) => Some(&ctx.review.doc.paths()[file].1),
        None => ctx.review.session().name.as_ref(),
    };
    let Some(name) = name else {
        return String::new();
    };
    for skip in 0..scope.len() {
        let parts: Vec<&str> = [name.as_str()]
            .into_iter()
            .chain((skip > 0).then_some("…"))
            .chain(scope[skip..].iter().copied())
            .collect();
        let title = format!(" {} ", parts.join(" › "));
        if Span::raw(&title).width() <= room {
            return title;
        }
    }
    format!(" {name} ")
}

fn stat(ctx: &Ctx, file: Option<usize>) -> Line<'static> {
    let theme = ctx.look.theme;
    match file.map(|file| ctx.review.doc.changes(file)) {
        Some((add, del)) if (add, del) != (0, 0) => Line::from(vec![
            Span::styled(format!(" +{add}"), Style::new().fg(theme.green)),
            Span::styled(format!(" -{del} "), Style::new().fg(theme.red)),
        ]),
        _ => Line::default(),
    }
}
