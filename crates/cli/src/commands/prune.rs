//! `cases prune`: moves closed and withdrawn cases out of the store, into
//! its archive or deleted (ST-13).

use std::io::Write as _;
use std::thread;
use std::time::Duration;

use cases_core::{Case, State, Store};
use cases_store_sqlite::Key;

use crate::commands::list::older_than;
use crate::commands::sweep::WRITE_PAUSE;
use crate::ctx::Ctx;
use crate::duration;
use crate::error::Error;
use crate::output;

/// How old a case's last event must be when neither `--age` nor the config
/// file says: 30 days.
const DEFAULT_AGE: Duration = Duration::from_hours(720);

/// The arguments of `cases prune`.
#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Only cases whose last event is older than this, such as 720h. 0 means
    /// any age. Default: the config file's prune-age, then 720h.
    #[arg(long, value_name = "DURATION", value_parser = duration::parse)]
    age: Option<Duration>,

    /// Only cases in these states: closed, withdrawn or both. Repeat or
    /// comma-separate.
    #[arg(
        long = "state",
        value_name = "STATE",
        value_delimiter = ',',
        default_value = "closed,withdrawn"
    )]
    states: Vec<String>,

    /// Delete the cases instead of moving them to the archive.
    #[arg(long)]
    delete: bool,

    /// Prune the cases. Without it, prune only prints what it would prune.
    #[arg(short, long)]
    yes: bool,
}

/// Archives, or deletes, each matching case in a transaction of its own, at
/// the revision this run read: a case written to since is refused and left,
/// as is one whose key the archive has already, and one that does not fold.
/// Prune goes on with the rest, then names the cases it did not prune and
/// exits 1.
pub(crate) fn run(args: &Args, ctx: &mut Ctx) -> Result<(), Error> {
    let states = states(&args.states)?;
    let age = age(args.age, ctx)?;

    let now = output::now()?;
    let (cases, unfolded) = ctx.cases_and_unfolded()?;
    let prune: Vec<_> = cases
        .into_iter()
        .filter(|(_, case)| states.contains(&case.state()) && older_than(case, age, now))
        .collect();

    if !args.yes {
        return preview(&prune, args.delete, ctx);
    }
    let mut failed = remove(&prune, args.delete, ctx)?;
    // A case that does not fold may be one to prune; it is left, and named,
    // and prune fails, as for a case it could not move (ST-13).
    for (key, why) in unfolded {
        failed.push(format!("{key}: cannot be loaded, and was left: {why}"));
    }
    not_pruned(&failed)
}

/// The states of `--state`: closed, withdrawn or both.
fn states(named: &[String]) -> Result<Vec<State>, Error> {
    named
        .iter()
        .map(|state| {
            let state = state.parse::<State>()?;
            if matches!(state, State::Closed | State::Withdrawn) {
                Ok(state)
            } else {
                Err(Error::new(format!(
                    "--state: prune takes closed or withdrawn cases, not {state}"
                )))
            }
        })
        .collect()
}

/// The age of `--age`, then the config file's prune-age, then 30 days.
fn age(flag: Option<Duration>, ctx: &Ctx) -> Result<Duration, Error> {
    match (flag, ctx.config.get("prune-age")) {
        (Some(age), _) => Ok(age),
        (None, Some(age)) => duration::parse(age)
            .map_err(|error| Error::new(format!("the config file's prune-age: {error}"))),
        (None, None) => Ok(DEFAULT_AGE),
    }
}

/// The word for what prune does to a case.
fn verb(delete: bool) -> &'static str {
    if delete { "deleted" } else { "archived" }
}

/// Without `--yes`: prints each case prune would prune, and how to.
fn preview(prune: &[(Key, Case)], delete: bool, ctx: &mut Ctx) -> Result<(), Error> {
    let verb = verb(delete);
    for (key, case) in prune {
        writeln!(ctx.out, "{key} {}, would be {verb}", case.state())?;
    }
    if !prune.is_empty() {
        let done = if delete {
            "deleted".to_owned()
        } else {
            format!("moved to the archive in {}", ctx.target)
        };
        eprintln!(
            "{} would be {done}. Pass --yes to prune them.",
            output::plural(prune.len() as u64, "case")
        );
    }
    Ok(())
}

/// Archives, or deletes, each case at the revision read, a pause after
/// each write. Gives the cases it could not, with why.
fn remove(prune: &[(Key, Case)], delete: bool, ctx: &mut Ctx) -> Result<Vec<String>, Error> {
    let verb = verb(delete);
    let mut failed = Vec::new();
    for (key, case) in prune {
        let revision = Some(case.revision());
        let removed = if delete {
            ctx.store.delete(key, revision)
        } else {
            ctx.store.archive(key, revision)
        };
        thread::sleep(WRITE_PAUSE);
        match removed {
            Ok(()) => writeln!(ctx.out, "{key} {verb}")?,
            Err(error) => failed.push(format!("{key}: {}", Error::from(error))),
        }
    }
    Ok(failed)
}

/// Fails naming the cases in `failed`, if there are any.
fn not_pruned(failed: &[String]) -> Result<(), Error> {
    if failed.is_empty() {
        return Ok(());
    }
    let was = if failed.len() == 1 { "was" } else { "were" };
    Err(Error::new(format!(
        "{} {was} not pruned:\n  {}",
        output::plural(failed.len() as u64, "case"),
        failed.join("\n  ")
    )))
}
