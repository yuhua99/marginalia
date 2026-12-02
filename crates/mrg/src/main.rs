mod app;
mod forge;
mod keymap;
mod settings;
mod theme;
mod ui;

use mrg_core::{doc, highlight, repo, review, session, store};

use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::execute;

use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use clap::{Parser, Subcommand};

use repo::Repo;
use session::{NewComment, Session};
use store::Store;

#[derive(Parser)]
#[command(
    name = "mrg",
    about = "Review code changes and discuss them with agents"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create a session for RANGE ([A]..<commit>|HEAD|staged|unstaged|refs/...; no A starts before the root; HEAD and refs/... follow the ref; staged..unstaged for what is not staged) and print its id
    New {
        range: String,
        #[arg(long)]
        name: Option<String>,
    },
    /// Print the diff of RANGE, as `new` takes it, each line with its old and new number for `comment`
    Diff {
        range: String,
        /// Only these paths, from the repo root
        paths: Vec<String>,
    },
    /// Add comments from a JSON file (`-` for stdin) to a session; prints {id, location} per comment
    Comment {
        #[arg(short, long)]
        session: String,
        file: PathBuf,
    },
    /// Open a session in the TUI
    Resume {
        #[arg(short, long)]
        session: String,
    },
    /// Block until a thread has a message the agent has not seen, then print every thread waiting on the agent as `show --only waiting` does and mark them seen, or until no TUI has the session open
    Wait {
        #[arg(short, long)]
        session: String,
    },
    /// Delete threads
    Delete {
        #[arg(short, long)]
        session: String,
        #[arg(required = true)]
        threads: Vec<String>,
    },
    /// Print a session as JSON
    Show {
        #[arg(short, long)]
        session: String,
        /// Only threads waiting on the agent
        #[arg(long, value_parser = ["waiting"])]
        only: Option<String>,
    },
    /// List sessions of the current repo as JSON
    List,
}

#[expect(clippy::print_stdout, reason = "the CLI's output")]
fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut repo = Repo::open()?;
    let store = Store::open(repo.common_dir())?;
    match cli.cmd {
        None => {
            need_terminal()?;
            tui(store, repo, None)
        }
        Some(Cmd::New { range, name }) => {
            let (base, end) = repo.resolve(&range)?;
            let mut session = Session::start(&repo, store.new_id(), range, base, end)?;
            if let Some(name) = name {
                session.set_name(&name)?;
            }
            store.save(&session)?;
            println!("{}", session.id);
            Ok(())
        }
        Some(Cmd::Diff { range, paths }) => {
            let (base, end) = repo.resolve(&range)?;
            print!("{}", repo::numbered(&repo.diff_now(&base, &end, &paths)?));
            Ok(())
        }
        Some(Cmd::Comment { session, file }) => {
            let mut text = String::new();
            if file.as_os_str() == "-" {
                std::io::stdin()
                    .read_to_string(&mut text)
                    .context("read stdin")?;
            } else {
                text = std::fs::read_to_string(&file)
                    .with_context(|| format!("read {}", file.display()))?;
            }
            let comments: Vec<NewComment> =
                serde_json::from_str(&text).context("parse comments")?;
            let (session, touched) = store.update(&session, |s| {
                s.follow(&mut repo)?;
                s.apply(comments, &mut repo)
            })?;
            for i in touched {
                let t = &session.threads[i];
                let location = session.location(&t.anchor);
                println!(
                    "{}",
                    serde_json::json!({ "id": t.id, "location": location })
                );
            }
            Ok(())
        }
        Some(Cmd::Resume { session }) => {
            need_terminal()?;
            let session = forge::resume(&mut repo, &store, &session, true)?;
            tui(store, repo, Some(session))
        }
        Some(Cmd::Wait { session: id }) => {
            let watch = store.watch(&id)?;
            loop {
                let open = store.is_open(&id)?;
                if store.load(&id)?.threads.iter().any(|t| t.queued()) {
                    let (mut session, _) = store.update(&id, |s| {
                        for t in s.threads.iter_mut().filter(|t| t.waiting_on_agent()) {
                            t.seen = t.messages.len();
                        }
                        Ok(())
                    })?;
                    session.threads.retain(|t| t.waiting_on_agent());
                    println!("{}", serde_json::to_string_pretty(&session.view()?)?);
                    return Ok(());
                }
                if !open {
                    println!("the review tab is closed and no thread waits on you");
                    return Ok(());
                }
                watch.wait(Duration::from_secs(1));
            }
        }
        Some(Cmd::Delete { session, threads }) => {
            store.update(&session, |s| s.delete_threads(&threads))?;
            Ok(())
        }
        Some(Cmd::Show { session, only }) => {
            let (mut session, _) = store.update(&session, |s| s.follow(&mut repo))?;
            if only.is_some() {
                session.threads.retain(|t| t.waiting_on_agent());
            }
            println!("{}", serde_json::to_string_pretty(&session.view()?)?);
            Ok(())
        }
        Some(Cmd::List) => {
            let list: Vec<_> = store
                .list()?
                .into_iter()
                .map(|(s, updated)| {
                    Ok(serde_json::json!({
                        "id": s.id,
                        "name": s.name,
                        "range": s.range,
                        "updated": updated,
                        "waiting_on_agent": s.waiting_on_agent_count(),
                        "open": store.is_open(&s.id)?,
                    }))
                })
                .collect::<Result<_>>()?;
            println!("{}", serde_json::to_string_pretty(&list)?);
            Ok(())
        }
    }
}

fn need_terminal() -> Result<()> {
    if !std::io::stdout().is_terminal() {
        bail!("mrg needs a terminal");
    }
    Ok(())
}

#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "called once the TUI has ended"
)]
fn copy(md: &str) -> Result<()> {
    print!("\x1b]52;c;{}\x07", STANDARD.encode(md));
    std::io::stdout().flush()?;
    eprintln!("sent threads waiting on the agent to the terminal clipboard (OSC 52)");
    Ok(())
}

fn tui(mut store: Store, mut repo: Repo, mut session: Option<Session>) -> Result<()> {
    let settings = settings::Settings::load()?;
    keymap::init(&settings.keys)?;
    let mut look = app::Look {
        theme: theme::find(&settings.theme),
        wrap: settings.wrap,
    };
    // A panic leaves through ratatui's hook, which knows nothing of the mouse or paste.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(
            std::io::stdout(),
            DisableBracketedPaste,
            DisableMouseCapture
        );
        hook(info);
    }));
    loop {
        let ctx = ratatui::run(|terminal| -> Result<Option<app::Ctx>> {
            // Pasted newlines must not send; Shift-Enter must differ from Enter. The key
            // flags end with the alternate screen; bracketed paste is turned off below.
            // The mouse reports clicks, drags, moves and the wheel; Shift-drag still selects
            // text in most terminals.
            execute!(
                std::io::stdout(),
                EnableBracketedPaste,
                EnableMouseCapture,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
            let (session, store, repo, look) = match session {
                Some(session) => (session, store, repo, look),
                None => {
                    let forges = settings.forges.clone();
                    let mut pick = ui::picker::Pick::new(store, repo, look, forges)?;
                    ui::picker::run(terminal, &mut pick)?;
                    let Some(session) = pick.open else {
                        return Ok(None);
                    };
                    (session, pick.store, pick.repo, pick.look)
                }
            };
            let mut ctx = app::Ctx::new(session, repo, store, look)?;
            app::run(terminal, &mut ctx)?;
            Ok(Some(ctx))
        });
        execute!(
            std::io::stdout(),
            DisableBracketedPaste,
            DisableMouseCapture
        )?;
        let ctx = ctx?;
        let Some(ctx) = ctx else {
            return Ok(());
        };
        let s = ctx.review.session();
        if ctx.copy
            && let Some(md) = s.markdown(&ctx.review.doc.thread_order())
        {
            copy(&md)?;
        }
        if !ctx.back {
            return Ok(());
        }
        (store, repo, session, look) = (ctx.review.store, ctx.review.repo, None, ctx.look);
    }
}
