use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::{Range, RangeInclusive};

use anyhow::Result;
use ratatui::Frame;
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::{Component, Ctx, Outcome};
use crate::doc::{Doc, Row, Side};
use crate::highlight::Colors;
use crate::repo::{Kind, short};
use crate::session::{Anchor, Place, Thread};
use crate::theme::Theme;
use crate::ui::confirm::Confirm;
use crate::ui::file_view::{self, FileView, Link, LinkPicker};
use crate::ui::input::Input;
use crate::ui::query::{self, Query};
use crate::ui::scroll::Scroll;
use crate::ui::{Mark, status_style};

const TAB: &str = "    ";
pub const INDENT: usize = 5;

#[derive(Default)]
pub struct DiffView {
    scroll: Scroll,
    mark: Option<usize>,
    draft: Option<(usize, Input)>,
    links: Option<LinkPicker>,
    search: Query,
    rows: Vec<(usize, Range<u16>)>,
    pressed: bool,
}

pub enum Drawn {
    Full(Vec<Line<'static>>, Style),
    Split([(Vec<Line<'static>>, Style); 2]),
}

impl Drawn {
    pub fn height(&self) -> usize {
        match self {
            Drawn::Full(lines, _) => lines.len(),
            Drawn::Split([l, r]) => l.0.len().max(r.0.len()),
        }
        .max(1)
    }
}

impl DiffView {
    fn selection(&self) -> RangeInclusive<usize> {
        let cursor = self.scroll.cursor();
        let mark = self.mark.unwrap_or(cursor);
        mark.min(cursor)..=mark.max(cursor)
    }

    pub fn thread_at_cursor(&self, ctx: &Ctx) -> Option<usize> {
        match ctx.review.doc.window(self.scroll.cursor(), 1).first() {
            Some(Row::Thread { idx }) => Some(*idx),
            _ => None,
        }
    }

    pub fn current_file(&self, ctx: &Ctx) -> Option<usize> {
        ctx.review.doc.file_at(self.current_row())
    }

    pub fn scope<'a>(&self, ctx: &'a Ctx) -> Vec<&'a str> {
        let Some((rev, path, line)) = ctx.review.doc.line_at(self.current_row()) else {
            return Vec::new();
        };
        ctx.highlighter
            .outline(rev, path)
            .map_or_else(Vec::new, |o| o.scope(line))
    }

    fn current_row(&self) -> usize {
        self.scroll.shown().unwrap_or(self.scroll.top().0)
    }

    pub fn start(&mut self, row: usize, input: Input) {
        self.scroll.go(row);
        self.mark = None;
        self.draft = Some((row, input));
    }

    pub fn moved(&mut self, moves: &[usize]) {
        let map = |row: usize| moves.get(row).copied().unwrap_or(row);
        self.scroll.remap(map);
        self.mark = self.mark.map(map);
        if let Some((row, _)) = &mut self.draft {
            *row = map(*row);
        }
    }

    pub fn next_unread(&mut self, ctx: &Ctx) -> bool {
        let (unread, threads) = (ctx.review.unread(), &ctx.review.session().threads);
        let hit = |idx: usize| unread.contains(&threads[idx].id);
        let doc = &ctx.review.doc;
        let row = doc
            .next_thread(self.scroll.cursor(), true, hit)
            .or_else(|| doc.next_thread(0, true, hit));
        if let Some(row) = row {
            self.scroll.center(row);
        }
        row.is_some()
    }

    pub fn search_title(&mut self, ctx: &Ctx) -> String {
        self.search.search_title(
            &ctx.review.doc,
            self.scroll.cursor(),
            &ctx.review.session().threads,
        )
    }

    fn find(&mut self, ctx: &mut Ctx, forward: bool) {
        let (cursor, len) = (self.scroll.settle(), ctx.review.doc.len());
        let (doc, threads) = ctx.review.doc_with_threads();
        if let Some(row) = self.search.find(doc, cursor, forward, threads) {
            self.scroll.center(row);
            if ctx.review.doc.len() != len {
                self.mark = None;
            }
        }
    }

    pub fn modal_key(&mut self, key: KeyEvent, ctx: &mut Ctx) -> Result<Option<Outcome>> {
        if let Some(picker) = &mut self.links {
            let Some(picked) = picker.key(key) else {
                return Ok(Some(Outcome::Consumed));
            };
            self.links = None;
            return Ok(Some(match picked {
                Some(link) => follow(&link, ctx)?,
                None => Outcome::Consumed,
            }));
        }
        if self.search.typing {
            if self.search.key(key) {
                self.find(ctx, true);
            }
            return Ok(Some(Outcome::Consumed));
        }
        let Some((_, input)) = &mut self.draft else {
            return Ok(None);
        };
        if let Outcome::Close = input.handle_key(key, ctx)? {
            self.draft = None;
        }
        Ok(Some(Outcome::Consumed))
    }

    pub fn busy(&self) -> bool {
        self.links.is_some() || self.draft.is_some() || self.search.typing
    }

    pub fn wheel(&mut self, down: bool) {
        self.scroll.wheel(down);
    }

    pub fn row_at(&self, y: u16) -> Option<usize> {
        drawn_at(&self.rows, y)
    }

    pub fn press(&mut self, y: u16) {
        let row = drawn_at(&self.rows, y);
        self.pressed = row.is_some();
        if let Some(row) = row {
            self.scroll.go(row);
            self.mark = None;
        }
    }

    pub fn drag(&mut self, y: u16, len: usize) {
        let (Some((_, first)), Some((_, last))) = (self.rows.first(), self.rows.last()) else {
            return;
        };
        if !self.pressed {
            return;
        }
        let cursor = self.scroll.cursor();
        let to = match drawn_at(&self.rows, y) {
            Some(row) => row,
            None if y < first.start => cursor.saturating_sub(1),
            None if y >= last.end => (cursor + 1).min(len - 1),
            None => return,
        };
        if to != cursor {
            self.mark.get_or_insert(cursor);
            self.scroll.go(to);
        }
    }

    pub fn release(&mut self) {
        self.pressed = false;
    }

    pub fn paste(&mut self, text: &str) {
        if self.search.typing {
            self.search.paste(text);
        } else if let Some((_, input)) = &mut self.draft {
            input.paste(text);
        }
    }

    pub fn jump(&mut self, row: usize) {
        self.scroll.jump(row);
        self.mark = None;
    }

    pub fn act(&mut self, action: &str, ctx: &mut Ctx) -> Result<Outcome> {
        if self.scroll.act(action, ctx.review.doc.len()) {
            return Ok(Outcome::Consumed);
        }
        let cursor = self.scroll.cursor();
        match action {
            "filter" => self.search = Query::start(),
            "next_thread" | "prev_thread" if !self.search.text.is_empty() => {
                self.find(ctx, action == "next_thread")
            }
            "next_thread" | "prev_thread" | "next_discussion" | "prev_discussion" => {
                let all = action.ends_with("thread");
                let threads = &ctx.review.session().threads;
                let hit = |idx: usize| all || threads[idx].discussed();
                let forward = action.starts_with("next");
                if let Some(i) = ctx.review.doc.next_thread(cursor, forward, hit) {
                    self.scroll.center(i);
                }
            }
            "next_file" | "prev_file" => {
                if let Some(i) = ctx.review.doc.next_file(cursor, action == "next_file") {
                    self.jump(i);
                }
            }
            "open" => {
                if let Some(idx) = self.thread_at_cursor(ctx) {
                    let mut links =
                        file_view::thread_links(&ctx.review.session().threads[idx], &ctx.files);
                    if links.len() > 1 {
                        self.links = Some(LinkPicker::new(links));
                    } else if let Some(link) = links.pop() {
                        return follow(&link, ctx);
                    }
                    return Ok(Outcome::Consumed);
                }
                let row = ctx
                    .review
                    .doc
                    .expand(cursor, |rev, path| ctx.review.repo.read(rev, path))?;
                self.scroll.go(row.min(ctx.review.doc.len() - 1));
                self.mark = None;
            }
            "select" => {
                self.mark = if self.mark.is_some() {
                    None
                } else {
                    Some(cursor)
                }
            }
            "cancel" if self.mark.is_some() => self.mark = None,
            "cancel" => self.search = Query::default(),
            "comment" => {
                if let Some(idx) = self.thread_at_cursor(ctx) {
                    let id = ctx.review.session().threads[idx].id.clone();
                    self.start(cursor, Input::reply(id));
                } else {
                    let selection = self.selection();
                    let anchor = ctx.review.doc.anchor_at(selection.clone());
                    let mut row = *selection.end();
                    if let Some(file) = ctx.review.doc.file_of(&anchor)
                        && ctx.review.doc.collapsed(file)
                    {
                        row = ctx.review.doc.expand_file(file);
                    }
                    self.start(row, Input::comment(anchor, ctx.review.session()));
                }
            }
            "edit" | "delete" => {
                if let Some(idx) = self.thread_at_cursor(ctx) {
                    let t = &ctx.review.session().threads[idx];
                    if action == "edit" {
                        if t.waiting_on_agent() {
                            self.start(cursor, Input::edit(idx, ctx.review.session()));
                        }
                    } else {
                        let question = if t.messages.len() == 1 {
                            format!("delete thread {}?", t.id)
                        } else {
                            "delete the last message?".to_string()
                        };
                        let id = t.id.clone();
                        return Ok(Outcome::Push(Box::new(
                            Confirm::new("Delete", question, "y delete  n/Esc cancel")
                                .on('y', move |ctx: &mut Ctx| {
                                    ctx.review.delete(&id)?;
                                    Ok(Outcome::Close)
                                })
                                .on('n', |_| Ok(Outcome::Close)),
                        )));
                    }
                }
            }
            "collapse" => {
                if let Some(file) = self.current_file(ctx) {
                    self.scroll.go(if ctx.review.doc.collapsed(file) {
                        ctx.review.doc.expand_file(file)
                    } else {
                        ctx.review.doc.collapse_file(file)
                    });
                    self.mark = None;
                }
            }
            _ => {}
        }
        Ok(Outcome::Consumed)
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect, ctx: &Ctx, pointer: Option<Position>) {
        let doc = &ctx.review.doc;
        self.scroll.clamp(doc.len());
        let selection = self.selection();
        let editing = self
            .draft
            .as_ref()
            .and_then(|(_, input)| input.editing())
            .map(str::to_string);
        let (search, cursor) = (&self.search.text, self.scroll.cursor());
        let marked = |i: usize, hover: bool, thread: Option<&Place>| {
            let mark = Mark::new(ctx.look.theme, selection.contains(&i), hover);
            let hit = query::hit_style(ctx.look.theme, i == cursor);
            let threads = (editing.as_deref(), thread);
            draw_row(ctx, doc, i, area.width, mark, threads, (search, hit))
        };
        let draft_at = self.draft.as_ref().map(|(row, _)| *row);
        let draft_height = self
            .draft
            .as_ref()
            .map_or(0, |(_, input)| input.height(area.width as usize));
        // The draft counts as part of its row, so it stays on screen with the cursor; under
        // a row taller than the screen, it shows from its end. Placing asks a row's height
        // often, and a row draws to tell it.
        let heights = RefCell::new(HashMap::new());
        let height = |i: usize| {
            *heights.borrow_mut().entry(i).or_insert_with(|| {
                marked(i, false, None).height() + if draft_at == Some(i) { draft_height } else { 0 }
            })
        };
        let from_end = draft_at == Some(self.scroll.cursor());
        self.scroll
            .place(area.height as usize, doc.len(), height, from_end);
        let thread = self
            .scroll
            .shown()
            .and(self.thread_at_cursor(ctx))
            .and_then(|idx| doc.place_of(idx));
        let pointer = pointer.filter(|&p| area.contains(p)).map(|p| p.y);
        let draft = &mut self.draft;
        self.rows = draw_rows(
            f,
            area,
            &self.scroll,
            doc,
            pointer,
            |i, hover| marked(i, hover, thread),
            |f, i, rest| match draft {
                Some((row, input)) if *row == i => {
                    let shown = draft_height.min(rest.height as usize);
                    input.render(
                        f,
                        Rect {
                            height: shown as u16,
                            ..rest
                        },
                        ctx,
                        None,
                    );
                    shown
                }
                _ => 0,
            },
        );
        if let Some(picker) = &mut self.links {
            picker.render(f, area, ctx.look.theme);
        }
    }
}

fn follow(link: &Link, ctx: &mut Ctx) -> Result<Outcome> {
    Ok(match FileView::open(ctx, link)? {
        Some(view) => Outcome::Push(Box::new(view)),
        None => Outcome::Consumed,
    })
}

pub fn draw_rows(
    f: &mut Frame,
    area: Rect,
    scroll: &Scroll,
    doc: &Doc,
    pointer: Option<u16>,
    draw: impl Fn(usize, bool) -> Drawn,
    mut under: impl FnMut(&mut Frame, usize, Rect) -> usize,
) -> Vec<(usize, Range<u16>)> {
    let h = area.height as usize;
    let half = area.width / 2;
    let (top, off) = scroll.top();
    let (mut y, mut i, mut skip) = (0, top, off);
    let mut rows = Vec::new();
    while y < h && i < doc.len() {
        let start = y;
        let mut drawn = draw(i, false);
        let shown = drawn.height().saturating_sub(skip).min(h - y);
        let lines = area.y + y as u16..area.y + (y + shown) as u16;
        if pointer.is_some_and(|p| lines.contains(&p)) {
            drawn = draw(i, true);
        }
        let rect = Rect {
            y: area.y + y as u16,
            height: shown as u16,
            ..area
        };
        let para = |lines, style| Paragraph::new(lines).style(style).scroll((skip as u16, 0));
        match drawn {
            Drawn::Full(lines, style) => f.render_widget(para(lines, style), rect),
            Drawn::Split([(left, ls), (right, rs)]) => {
                f.render_widget(
                    para(left, ls),
                    Rect {
                        width: half,
                        ..rect
                    },
                );
                let right_rect = Rect {
                    x: area.x + half,
                    width: area.width - half,
                    ..rect
                };
                f.render_widget(para(right, rs), right_rect);
            }
        }
        y += shown;
        if y < h {
            let rest = Rect {
                y: area.y + y as u16,
                height: (h - y) as u16,
                ..area
            };
            y += under(f, i, rest);
        }
        rows.push((i, area.y + start as u16..area.y + y as u16));
        i += 1;
        skip = 0;
    }
    rows
}

pub fn drawn_at(rows: &[(usize, Range<u16>)], y: u16) -> Option<usize> {
    rows.iter()
        .find(|(_, lines)| lines.contains(&y))
        .map(|(i, _)| *i)
}

pub fn draw_row(
    ctx: &Ctx,
    doc: &Doc,
    i: usize,
    width: u16,
    mark: Mark,
    (editing, thread): (Option<&str>, Option<&Place>),
    search: (&str, Style),
) -> Drawn {
    let theme = ctx.look.theme;
    let header = Style::new().fg(theme.blue).add_modifier(Modifier::BOLD);
    let text = match &doc.window(i, 1)[0] {
        Row::Session => "# session".to_string(),
        Row::Commit { sha, message } => {
            let title = mark.lit(Span::raw(format!("# commit {}", short(sha))));
            let mut lines = vec![Line::from(title).style(header)];
            let options = textwrap::Options::new((width as usize).saturating_sub(INDENT).max(10))
                .word_separator(textwrap::WordSeparator::AsciiSpace)
                .word_splitter(textwrap::WordSplitter::NoHyphenation);
            for l in message.lines() {
                for part in textwrap::wrap(&clean(l), &options) {
                    let mut spans = vec![Span::raw(" ".repeat(INDENT))];
                    let body = vec![Span::raw(part.into_owned())];
                    spans.extend(query::mark(body, search.0, search.1));
                    lines.push(Line::from(spans));
                }
            }
            return Drawn::Full(lines, Style::new());
        }
        Row::File {
            file,
            status,
            path,
            note,
        } => {
            let mut rest = String::new();
            if let Some(note) = note {
                rest.push_str(&format!("  ({note})"));
            }
            if doc.collapsed(*file) {
                rest.push_str("  (reviewed)");
            }
            let mut spans = vec![
                Span::styled(status.to_string(), status_style(*status, theme)),
                Span::raw(" "),
            ];
            let path = query::mark(vec![Span::raw(path.clone())], search.0, search.1);
            spans.extend(path.into_iter().map(|s| mark.lit(s)));
            spans.push(Span::raw(rest));
            return Drawn::Full(vec![Line::from(spans)], header);
        }
        Row::Fold { hidden, .. } => {
            let text = match hidden {
                Some(n) => format!("{n} unchanged lines"),
                None => "more lines".to_string(),
            };
            let line = Line::from(vec![
                Span::raw(" ".repeat(INDENT - 4)),
                mark.lit(Span::raw("...")),
                Span::raw(format!(" {text}")),
            ]);
            return Drawn::Full(vec![line], Style::new().fg(theme.dim));
        }
        Row::Thread { idx } => {
            return Drawn::Full(
                thread_lines(
                    ctx,
                    *idx,
                    !doc.at_top(i),
                    editing == Some(ctx.review.session().threads[*idx].id.as_str())
                        && ctx.review.session().threads[*idx].waiting_on_agent(),
                    width as usize,
                    mark,
                    search,
                ),
                Style::new().bg(theme.surface),
            );
        }
        Row::Code { file, left, right } => {
            let (left_rev, right_rev) = doc.revs();
            let (old_path, new_path) = &doc.paths()[*file];
            let colors = |side: &Option<Side>, rev, path| {
                side.as_ref().and_then(|_| ctx.highlighter.get(rev, path))
            };
            let on = |side: &Option<Side>, old: bool| {
                let path = if old { old_path } else { new_path };
                matches!(
                    (side, thread),
                    (Some(s), Some(Place::Lines { file, start, end, old: o }))
                        if *o == old && file == path && (*start..=*end).contains(&s.lineno)
                )
            };
            if doc.one_sided(*file) {
                let (side, colors, old) = match right {
                    Some(_) => (right, colors(right, right_rev, new_path), false),
                    None => (left, colors(left, left_rev, old_path), true),
                };
                let (lines, style) = code_lines(
                    side.as_ref(),
                    colors,
                    width as usize,
                    (mark, on(side, old)),
                    theme,
                    ctx.look.wrap,
                    search,
                );
                return Drawn::Full(lines, style);
            }
            let half = width / 2;
            return Drawn::Split([
                code_lines(
                    left.as_ref(),
                    colors(left, left_rev, old_path),
                    half as usize,
                    (mark, on(left, true)),
                    theme,
                    ctx.look.wrap,
                    search,
                ),
                code_lines(
                    right.as_ref(),
                    colors(right, right_rev, new_path),
                    (width - half) as usize,
                    (mark, on(right, false)),
                    theme,
                    ctx.look.wrap,
                    search,
                ),
            ]);
        }
    };
    Drawn::Full(vec![Line::from(mark.lit(Span::raw(text)))], header)
}

fn code_lines(
    side: Option<&Side>,
    colors: Option<&Colors>,
    width: usize,
    (mark, thread): (Mark, bool),
    theme: &Theme,
    wrap: bool,
    search: (&str, Style),
) -> (Vec<Line<'static>>, Style) {
    let Some(s) = side else {
        return (Vec::new(), Style::new());
    };
    let hits = query::hits(&s.text, search.0);
    let (color, bg, emph) = match s.kind {
        Kind::Ctx => (theme.dim, theme.bg, theme.bg),
        Kind::Del => (theme.red, theme.del_bg, theme.del_emph),
        Kind::Add => (theme.green, theme.add_bg, theme.add_emph),
    };
    let mut gutter = Style::new().fg(color);
    if thread {
        gutter = gutter.bg(theme.surface);
    }
    let number = format!("{:>1$} ", s.lineno, INDENT - 1);
    let gutter_width = number.len();
    let digits = number.trim();
    let text_width = width.saturating_sub(gutter_width).max(1);
    let mut runs = colors
        .and_then(|c| c.get(s.lineno as usize - 1))
        .into_iter()
        .flatten();
    let (mut run_end, mut fg) = (0, None);

    let mut lines = Vec::new();
    let mut spans = vec![
        Span::styled(" ".repeat(gutter_width - digits.len() - 1), gutter),
        mark.lit(Span::styled(digits.to_string(), gutter)),
        Span::styled(" ", gutter),
    ];
    let (mut chunk, mut chunk_style, mut col) = (String::new(), Style::new(), 0);
    for (at, g) in s.text.grapheme_indices(true) {
        while at >= run_end {
            match runs.next() {
                Some((slot, len)) => {
                    fg = Some(theme.slot(*slot));
                    run_end += len;
                }
                None => {
                    fg = None;
                    run_end = usize::MAX;
                }
            }
        }
        let g = match g {
            "\t" => TAB,
            "\r" | "\n" => continue,
            g => g,
        };
        let w = g.width();
        if col + w > text_width && !wrap {
            break;
        }
        if col + w > text_width && col > 0 {
            spans.push(Span::styled(std::mem::take(&mut chunk), chunk_style));
            lines.push(Line::from(std::mem::take(&mut spans)));
            spans.push(Span::styled(" ".repeat(gutter_width), gutter));
            col = 0;
        }
        let mut style = Style::new();
        if let Some(fg) = fg {
            style = style.fg(fg);
        }
        if s.emph.iter().any(|r| r.contains(&at)) {
            style = style.bg(emph);
        }
        if hits.iter().any(|r| r.contains(&at)) {
            style = style.patch(search.1);
        }
        if style != chunk_style && !chunk.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut chunk), chunk_style));
        }
        chunk_style = style;
        chunk.push_str(g);
        col += w;
    }
    spans.push(Span::styled(chunk, chunk_style));
    lines.push(Line::from(spans));
    (lines, Style::new().bg(bg))
}

fn thread_lines(
    ctx: &Ctx,
    idx: usize,
    inline: bool,
    hide_last: bool,
    width: usize,
    mark: Mark,
    search: (&str, Style),
) -> Vec<Line<'static>> {
    let theme = ctx.look.theme;
    let t: &Thread = &ctx.review.session().threads[idx];
    let line = |spans: Vec<Span<'static>>| {
        Line::from([vec![Span::raw(" ".repeat(INDENT))], spans].concat())
    };
    let inner = width.saturating_sub(INDENT);
    let place = match ctx.review.doc.place_of(idx) {
        Some(Place::Whole) if matches!(t.anchor, Anchor::Lines { .. } | Anchor::File { .. }) => {
            ctx.review.session().location(&t.anchor)
        }
        Some(p) if inline => p.inline(),
        _ => ctx.review.session().location(&t.anchor),
    };
    let header = format!("{}  {place}", t.id);
    let header_style = Style::new().add_modifier(Modifier::BOLD);
    let mut header = vec![mark.lit(Span::styled(header, header_style))];
    let links = file_view::thread_links(t, &ctx.files).len();
    if links > 0 {
        let s = if links == 1 { "" } else { "s" };
        header.push(Span::styled(
            format!("  [{links} link{s}]"),
            header_style.fg(theme.blue),
        ));
    }
    let mut lines = vec![line(header)];
    let link = Style::new()
        .fg(theme.blue)
        .add_modifier(Modifier::UNDERLINED);
    for m in &t.messages[..t.messages.len() - hide_last as usize] {
        let who = Style::new().fg(if m.from == "user" {
            theme.teal
        } else {
            theme.mauve
        });
        let indent = m.from.width() + 2;
        let body_width = inner.saturating_sub(indent).max(10);
        let options = textwrap::Options::new(body_width)
            .word_separator(textwrap::WordSeparator::AsciiSpace)
            .word_splitter(textwrap::WordSplitter::NoHyphenation);
        let mut first = true;
        for l in m.body.lines() {
            for part in textwrap::wrap(&clean(l), &options) {
                let prefix = if first {
                    format!("{}: ", m.from)
                } else {
                    " ".repeat(indent)
                };
                first = false;
                let mut body = Vec::new();
                let mut at = 0;
                for (range, _) in file_view::links(&part, &ctx.files) {
                    body.push(Span::raw(part[at..range.start].to_string()));
                    body.push(Span::styled(part[range.clone()].to_string(), link));
                    at = range.end;
                }
                body.push(Span::raw(part[at..].to_string()));
                let mut spans = vec![Span::styled(prefix, who)];
                spans.extend(query::mark(body, search.0, search.1));
                lines.push(line(spans));
            }
        }
    }
    lines
}

fn clean(s: &str) -> String {
    s.replace('\t', TAB).replace('\r', "")
}
