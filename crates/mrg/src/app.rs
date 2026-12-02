use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyEvent, KeyEventKind, MouseButton, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::widgets::{Block, Paragraph};
use ratatui::{DefaultTerminal, Frame};
use unicode_width::UnicodeWidthStr;

use crate::highlight::Highlighter;
use crate::repo::Repo;
use crate::review;
use crate::session::Session;
use crate::store::{Open, Store, Watch};
use crate::theme::Theme;
use crate::ui;
use crate::ui::file_view::Files;
use crate::ui::review::Review;

pub struct Ctx {
    pub review: review::Review,
    pub copy: bool,
    pub back: bool,
    pub highlighter: Highlighter,
    pub look: Look,
    pub files: Files,
    watch: Watch,
    _open: Option<Open>,
    stale: bool,
    toast: Vec<String>,
    toast_at: Instant,
}

const TOAST: Duration = Duration::from_secs(3);

pub struct Look {
    pub theme: &'static Theme,
    pub wrap: bool,
}

impl AsRef<Look> for Ctx {
    fn as_ref(&self) -> &Look {
        &self.look
    }
}

impl AsMut<Look> for Ctx {
    fn as_mut(&mut self) -> &mut Look {
        &mut self.look
    }
}

impl Ctx {
    pub fn new(session: Session, repo: Repo, store: Store, look: Look) -> Result<Ctx> {
        let watch = store.watch(&session.id)?;
        let open = store.hold_open(&session.id)?;
        let mut review = review::Review::new(session, repo, store)?;
        let end = review.session().end.clone();
        let files = Files::new(review.repo.files(&end)?);
        let highlighter = Highlighter::new(review.repo.blobs());
        Ok(Ctx {
            review,
            copy: false,
            back: false,
            highlighter,
            look,
            files,
            watch,
            _open: open,
            stale: false,
            toast: Vec::new(),
            toast_at: Instant::now(),
        })
    }

    fn notify(&mut self, tip: &str) {
        let mut news: Vec<String> = self
            .review
            .take_replied()
            .into_iter()
            .map(|id| format!("{id} agent replied"))
            .collect();
        if self.review.session().tip != tip {
            news.push("range changed: reopen the session to see it".to_string());
        }
        if news.is_empty() {
            return;
        }
        if self.toast_at.elapsed() >= TOAST {
            self.toast.clear();
        }
        for n in news {
            if !self.toast.contains(&n) {
                self.toast.push(n);
            }
        }
        self.toast_at = Instant::now();
    }

    fn toast_due(&mut self) -> bool {
        let due = !self.toast.is_empty() && self.toast_at.elapsed() >= TOAST;
        if due {
            self.toast.clear();
        }
        due
    }
}

pub enum Outcome<C = Ctx> {
    Consumed,
    Unchanged,
    Push(Box<dyn Component<C>>),
    Close,
    Quit,
}

#[derive(Clone, Copy)]
pub enum Mouse {
    Wheel { down: bool },
    Press,
    Drag { from: Position },
    Release { from: Position },
}

pub trait Component<C = Ctx> {
    fn render(&mut self, f: &mut Frame, area: Rect, ctx: &C, pointer: Option<Position>);
    fn handle_key(&mut self, key: KeyEvent, ctx: &mut C) -> Result<Outcome<C>>;
    fn paste(&mut self, _text: &str) {}
    fn mouse(&mut self, _m: Mouse, _at: Position, _ctx: &mut C) -> Result<Outcome<C>> {
        Ok(Outcome::Unchanged)
    }
    fn target(&self, _at: Position) -> Option<(usize, Option<usize>)> {
        None
    }
    fn hints(&self) -> Option<&str> {
        None
    }
    fn moved(&mut self, _moves: &[usize]) {}
}

pub struct Layers<C> {
    layers: Vec<Box<dyn Component<C>>>,
    pointer: Option<Position>,
    press: Option<Position>,
    pending: Option<Event>,
}

impl<C: AsRef<Look>> Layers<C> {
    pub fn new(bottom: impl Component<C> + 'static) -> Layers<C> {
        Layers {
            layers: vec![Box::new(bottom)],
            pointer: None,
            press: None,
            pending: None,
        }
    }

    pub fn render(&mut self, f: &mut Frame, ctx: &C) -> Rect {
        let theme = ctx.as_ref().theme;
        ui::clear(f, f.area(), theme);
        let [body, foot] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(f.area());
        f.render_widget(
            Paragraph::new(
                self.layers
                    .iter()
                    .rev()
                    .find_map(|l| l.hints())
                    .unwrap_or_default(),
            )
            .style(Style::new().fg(theme.dim)),
            foot,
        );
        let top = self.layers.len() - 1;
        for (i, layer) in self.layers.iter_mut().enumerate() {
            let pointer = self.pointer.filter(|_| i == top);
            layer.render(f, body, ctx, pointer);
        }
        foot
    }

    pub fn moved(&mut self, moves: &[usize]) {
        for layer in &mut self.layers {
            layer.moved(moves);
        }
    }

    pub fn wait(
        &mut self,
        ctx: &mut C,
        mut read: impl FnMut(&mut C) -> Result<Option<Event>>,
    ) -> Result<bool> {
        let mut draw = false;
        // Mouse events already waiting go in before the draw: one draw catches up with a
        // burst of pointer moves, rather than one per move. Anything else acts on the screen
        // drawn: a key after them waits for the draw, and a key that changes the screen draws
        // before the next event, as moves through a tall row go by the lines laid out.
        while !draw || event::poll(Duration::ZERO)? {
            let event = match self.pending.take() {
                Some(event) => event,
                None => match read(ctx)? {
                    Some(event) => event,
                    None => break,
                },
            };
            let mouse = matches!(event, Event::Mouse(_));
            if draw && !mouse {
                self.pending = Some(event);
                break;
            }
            match self.event(event, ctx)? {
                Outcome::Unchanged => {}
                Outcome::Quit => return Ok(true),
                _ if !mouse => break,
                _ => draw = true,
            }
        }
        Ok(false)
    }

    fn event(&mut self, event: Event, ctx: &mut C) -> Result<Outcome<C>> {
        let top = self.layers.last_mut().expect("the bottom layer");
        let outcome = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => top.handle_key(key, ctx)?,
            Event::Paste(text) => {
                top.paste(&text);
                Outcome::Consumed
            }
            Event::Mouse(m) => {
                let at = Position::new(m.column, m.row);
                let before = self.pointer.replace(at);
                match m.kind {
                    MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                        let down = m.kind == MouseEventKind::ScrollDown;
                        top.mouse(Mouse::Wheel { down }, at, ctx)?
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        self.press = Some(at);
                        top.mouse(Mouse::Press, at, ctx)?
                    }
                    MouseEventKind::Drag(MouseButton::Left) => match self.press {
                        Some(from) => top.mouse(Mouse::Drag { from }, at, ctx)?,
                        None => Outcome::Unchanged,
                    },
                    MouseEventKind::Up(MouseButton::Left) => match self.press.take() {
                        Some(from) => top.mouse(Mouse::Release { from }, at, ctx)?,
                        None => Outcome::Unchanged,
                    },
                    MouseEventKind::Moved
                        if before.and_then(|p| top.target(p)) != top.target(at) =>
                    {
                        Outcome::Consumed
                    }
                    _ => Outcome::Unchanged,
                }
            }
            _ => Outcome::Consumed,
        };
        match outcome {
            Outcome::Push(layer) => self.layers.push(layer),
            Outcome::Close => {
                self.layers.pop();
            }
            outcome => return Ok(outcome),
        }
        Ok(Outcome::Consumed)
    }
}

pub fn run(terminal: &mut DefaultTerminal, ctx: &mut Ctx) -> Result<()> {
    let mut layers = Layers::new(Review::new());
    loop {
        if std::mem::take(&mut ctx.stale) {
            let tip = ctx.review.session().tip.clone();
            ctx.review.reload()?;
            ctx.notify(&tip);
        }
        if let Some(moves) = ctx.review.take_moves() {
            layers.moved(&moves);
        }
        ctx.highlighter.receive();
        terminal.draw(|f| {
            layers.render(f, ctx);
            toast(f, ctx);
        })?;
        ctx.highlighter.flush(&mut ctx.review.repo);
        let quit = layers.wait(ctx, |ctx| {
            loop {
                ctx.stale |= ctx.watch.changed();
                if ctx.highlighter.receive() | ctx.stale | ctx.toast_due() {
                    return Ok(None);
                }
                let tick = if ctx.highlighter.busy() { 30 } else { 200 };
                if event::poll(Duration::from_millis(tick))? {
                    return Ok(Some(event::read()?));
                }
            }
        })?;
        if quit {
            return Ok(());
        }
    }
}

fn toast(f: &mut Frame, ctx: &Ctx) {
    if ctx.toast.is_empty() {
        return;
    }
    let area = f.area();
    let width = ctx.toast.iter().map(|t| t.width()).max().unwrap_or(0) as u16 + 4;
    let height = (ctx.toast.len() as u16 + 2).min(area.height);
    let rect = Rect {
        x: area.right().saturating_sub(width + 1),
        y: area.bottom().saturating_sub(height + 1),
        width: width.min(area.width),
        height,
    };
    let theme = ctx.look.theme;
    ui::clear(f, rect, theme);
    let lines: Vec<String> = ctx.toast.iter().map(|t| format!(" {t}")).collect();
    f.render_widget(
        Paragraph::new(lines.join("\n"))
            .block(Block::bordered().border_style(Style::new().fg(theme.accent))),
        rect,
    );
}
