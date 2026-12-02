use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::Ctx;
use crate::repo::short;
use crate::review::View;
use crate::session::Anchor;
use crate::ui::commit_row::{Columns, mark};
use crate::ui::query::Query;
use crate::ui::scroll::Scroll;
use crate::ui::{Mark, boxed, check, checked_bar, row_at, status_style};

#[derive(Default, PartialEq)]
enum Kind {
    #[default]
    Commits,
    Files,
    Threads,
}

#[derive(Default)]
pub struct Sidebar {
    kind: Kind,
    pin: Option<String>,
    scroll: Scroll,
    checked: Option<Option<(usize, usize)>>,
    anchor: Option<usize>,
    len: usize,
    filter: Query,
}

#[derive(Clone, Copy)]
pub enum Entry {
    View(usize),
    File(usize),
    Thread(usize),
    Other,
}

impl Entry {
    pub fn anchor(self, ctx: &Ctx) -> Option<Anchor> {
        match self {
            Entry::View(v) => Some(match &ctx.review.views()[v] {
                View::Commit(c) => Anchor::Commit {
                    commit: c.sha.clone(),
                },
                View::Uncommitted(_) => Anchor::Session,
            }),
            Entry::File(file) => Some(ctx.review.doc.file_anchor(file)),
            Entry::Thread(_) | Entry::Other => None,
        }
    }
}

struct Item {
    entry: Entry,
    checked: Option<bool>,
    indent: usize,
    text: String,
    style: Style,
}

impl Sidebar {
    pub fn files() -> Sidebar {
        Sidebar {
            kind: Kind::Files,
            ..Sidebar::default()
        }
    }

    pub fn threads() -> Sidebar {
        Sidebar {
            kind: Kind::Threads,
            ..Sidebar::default()
        }
    }

    pub fn len(&self, ctx: &Ctx) -> usize {
        self.items(ctx).len()
    }

    fn items(&self, ctx: &Ctx) -> Vec<Item> {
        match self.kind {
            Kind::Commits => views(ctx, self.checked),
            Kind::Files => files(ctx, &self.filter.text),
            Kind::Threads => threads(ctx),
        }
    }

    pub fn entry(&self, ctx: &Ctx) -> Entry {
        self.items(ctx)
            .get(self.scroll.cursor())
            .map_or(Entry::Other, |i| i.entry)
    }

    pub fn checked(&self) -> Option<(usize, usize)> {
        self.checked.flatten()
    }

    pub fn focus(&mut self, ctx: &Ctx, focused: bool) {
        let shown = ctx.review.shown().bounds(ctx.review.views().len());
        self.checked = focused.then_some(Some(shown));
    }

    pub fn typing(&self) -> bool {
        self.filter.typing
    }

    pub fn row_at(&self, area: Rect, y: u16) -> Option<usize> {
        row_at(area, self.scroll.top().0, self.len, y)
    }

    pub fn click(&mut self, area: Rect, y: u16) -> bool {
        let row = self.row_at(area, y);
        if let Some(row) = row {
            self.scroll.go(row);
            self.pin = None;
        }
        row.is_some()
    }

    pub fn press(&mut self, area: Rect, y: u16, ctx: &Ctx) {
        self.anchor = None;
        if self.click(area, y)
            && let Entry::View(v) = self.entry(ctx)
        {
            self.anchor = Some(v);
            self.checked = Some(Some((v, v)));
        }
    }

    pub fn drag(&mut self, area: Rect, y: u16, ctx: &Ctx) {
        if let Some(from) = self.anchor
            && self.click(area, y)
            && let Entry::View(v) = self.entry(ctx)
        {
            self.checked = Some(Some((from.min(v), from.max(v))));
        }
    }

    pub fn release(&mut self) -> bool {
        self.anchor.take().is_some()
    }

    pub fn wheel(&mut self, down: bool) {
        self.scroll.wheel(down);
    }

    pub fn settle(&mut self) {
        self.scroll.settle();
    }

    pub fn filter_key(&mut self, key: KeyEvent) -> bool {
        if !self.filter.typing {
            return false;
        }
        self.filter.key(key);
        self.scroll.go(0);
        true
    }

    pub fn paste(&mut self, text: &str) {
        if self.filter.typing {
            self.filter.paste(text);
            self.scroll.go(0);
        }
    }

    pub fn act(&mut self, action: &str, ctx: &Ctx) {
        let len = self.items(ctx).len();
        self.scroll.act(action, len);
        self.pin = None;
        match action {
            "filter" if self.kind == Kind::Files => self.filter.typing = true,
            "cancel" if self.kind == Kind::Files => {
                self.filter = Query::default();
                self.scroll.go(0);
            }
            _ => {}
        }
        if action == "check"
            && let Entry::View(v) = self.entry(ctx)
            && let Some(checked) = &mut self.checked
        {
            *checked = check(*checked, v);
        }
    }

    pub fn render(
        &mut self,
        f: &mut Frame,
        area: Rect,
        ctx: &Ctx,
        focused: bool,
        pointer: Option<Position>,
        current: Option<usize>,
    ) {
        let items = self.items(ctx);
        self.len = items.len();
        if self.kind == Kind::Threads {
            let threads = &ctx.review.session().threads;
            let id = |e: Entry| match e {
                Entry::Thread(i) => Some(threads[i].id.as_str()),
                _ => None,
            };
            if let Some(row) = self
                .pin
                .as_deref()
                .and_then(|pin| items.iter().position(|i| id(i.entry) == Some(pin)))
                && row != self.scroll.cursor()
            {
                self.scroll.go(row);
            }
            self.pin = items
                .get(self.scroll.cursor())
                .and_then(|i| id(i.entry))
                .map(String::from);
        }
        let height = area.height.saturating_sub(2) as usize;
        self.scroll.place(height, items.len(), |_| 1, false);
        let (top, cursor) = (self.scroll.top().0, self.scroll.cursor());
        let hovered = pointer
            .filter(|&p| area.contains(p))
            .and_then(|p| self.row_at(area, p.y));
        let columns = Columns::new(ctx.review.views().iter().filter_map(|v| match v {
            View::Commit(c) => Some(c),
            _ => None,
        }));
        let width = (area.width as usize).saturating_sub(2 + 2);
        let mut checked_rows = Vec::new();
        let lines: Vec<Line> = items
            .iter()
            .skip(top)
            .take(height)
            .enumerate()
            .map(|(row, item)| {
                if (self.kind == Kind::Commits && item.checked == Some(true))
                    || matches!(item.entry, Entry::File(file) if Some(file) == current)
                {
                    checked_rows.push(row);
                }
                let on = Mark::new(
                    ctx.look.theme,
                    focused && cursor == top + row,
                    hovered == Some(top + row),
                );
                let mut spans = vec![Span::raw(" ".repeat(item.indent))];
                spans.extend(item.checked.map(|on| mark(on, ctx.look.theme)));
                if let Entry::File(file) = item.entry {
                    let s = ctx.review.doc.status(file);
                    spans.push(Span::styled(
                        format!("{s} "),
                        status_style(s, ctx.look.theme),
                    ));
                }
                if let Entry::View(v) = item.entry
                    && let View::Commit(c) = &ctx.review.views()[v]
                {
                    spans.extend(columns.row(c, width, ctx.look.theme, on));
                    return Line::from(spans);
                }
                let hover = on.hover && !matches!(item.entry, Entry::Other);
                spans.push(Mark { hover, ..on }.lit(Span::styled(item.text.clone(), item.style)));
                Line::from(spans)
            })
            .collect();
        let name = match self.kind {
            Kind::Commits => " Commits ",
            Kind::Files => " Files ",
            Kind::Threads => " Threads ",
        };
        let title = name.to_string() + &self.filter.title();
        let block = boxed(title, focused, ctx.look.theme);
        let inner = block.inner(area);
        for row in checked_rows {
            checked_bar(f, inner, inner.y + row as u16, ctx.look.theme);
        }
        f.render_widget(Paragraph::new(lines).block(block), area);
    }
}

fn views(ctx: &Ctx, checked: Option<Option<(usize, usize)>>) -> Vec<Item> {
    let within = |range: (usize, usize), v| (range.0..=range.1).contains(&v);
    let shown = ctx.review.shown().bounds(ctx.review.views().len());
    ctx.review
        .views()
        .iter()
        .enumerate()
        .map(|(v, view)| {
            let on = match checked {
                Some(range) => range.is_some_and(|range| within(range, v)),
                None => within(shown, v),
            };
            let text = match view {
                View::Commit(_) => String::new(),
                View::Uncommitted(name) => name.to_string(),
            };
            Item {
                entry: Entry::View(v),
                checked: Some(on),
                indent: 0,
                text,
                style: Style::new(),
            }
        })
        .rev()
        .collect()
}

fn threads(ctx: &Ctx) -> Vec<Item> {
    let threads = &ctx.review.session().threads;
    let unread = ctx.review.unread();
    let theme = ctx.look.theme;
    let groups: [(&str, _, Vec<usize>); 3] = [
        (
            "Queued",
            theme.yellow,
            (0..threads.len())
                .filter(|&i| threads[i].queued())
                .collect(),
        ),
        (
            "Working",
            theme.blue,
            (0..threads.len())
                .filter(|&i| threads[i].waiting_on_agent() && !threads[i].queued())
                .collect(),
        ),
        (
            "Unread",
            theme.green,
            (0..threads.len())
                .filter(|&i| unread.contains(&threads[i].id))
                .collect(),
        ),
    ];
    let mut items = Vec::new();
    for (name, color, idx) in groups {
        let style = Style::new().fg(color);
        if idx.is_empty() {
            continue;
        }
        items.push(Item {
            entry: Entry::Other,
            checked: None,
            indent: 0,
            text: format!("{name} ({})", idx.len()),
            style,
        });
        for i in idx {
            let t = &threads[i];
            let place = match &t.anchor {
                Anchor::Lines { file, .. } | Anchor::File { file, .. } => {
                    file.rsplit('/').next().unwrap_or(file).to_string()
                }
                Anchor::Commit { commit } => format!("commit {}", short(commit)),
                Anchor::Session => "session".to_string(),
            };
            items.push(Item {
                entry: Entry::Thread(i),
                checked: None,
                indent: 2,
                text: format!("{} {place}", t.id),
                style,
            });
        }
    }
    items
}

fn files(ctx: &Ctx, filter: &str) -> Vec<Item> {
    let mut items = Vec::new();
    let filter = filter.to_lowercase();
    let mut prev: Vec<&str> = Vec::new();
    for (file, (_, path)) in ctx.review.doc.paths().iter().enumerate() {
        if !path.to_lowercase().contains(&filter) {
            continue;
        }
        let mut dirs: Vec<&str> = path.split('/').collect();
        let name = dirs.pop().unwrap_or_default();
        let same = prev.iter().zip(&dirs).take_while(|(a, b)| a == b).count();
        for (depth, dir) in dirs.iter().enumerate().skip(same) {
            items.push(Item {
                entry: Entry::Other,
                checked: None,
                indent: 2 * depth,
                text: format!("{dir}/"),
                style: Style::new(),
            });
        }
        items.push(Item {
            entry: Entry::File(file),
            checked: Some(ctx.review.doc.collapsed(file)),
            indent: 2 * dirs.len(),
            text: name.to_string(),
            style: Style::new(),
        });
        prev = dirs;
    }
    items
}
