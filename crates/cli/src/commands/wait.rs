//! `cases wait`: blocks until a case is the agent's turn, or the human's,
//! and prints the cases waiting (AG-03 to AG-06). A wait that listens takes
//! the messages sent to its worker or labels, and keeps a listening record
//! while it runs (AG-16, ST-16). A steady or patient wait keeps collecting
//! after the first event, so a burst of answers wakes the agent once (AG-18).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::mem;
use std::ops::ControlFlow;
use std::thread;
use std::time::{Duration, Instant};

use cases_core::Store as _;
use cases_core::{
    Actor, Answer, Author, Case, Event, EventType, Kind, Park, Pickup, Record, State, Time,
    Urgency, Version, Withdraw,
};
use cases_store_sqlite::{Cases, HEARTBEAT, Key, Writer};
use serde::Serialize;

use crate::commands::doing;
use crate::commands::list::Filter;
use crate::commands::sweep::WRITE_PAUSE;
use crate::commands::write;
use crate::ctx::{self, Ctx};
use crate::duration;
use crate::error::{Error, Status};
use crate::forward::{FarLocks, Writing};
use crate::output::{self, Actors, CaseJson};
use crate::store::{AnyStore, Failure, HOLD_MAX, Poller};

pub(crate) mod lock;

/// How long after a listening write that failed a wait tries it again: a
/// heartbeat, so that a fault that lasts costs the store no more writes
/// than a wait that works, rather than one at every read, while a worker
/// it could not record is tried again well inside the time a record lasts.
const RETRY: Duration = HEARTBEAT;

/// How long wait sleeps between reads of a local store. A remote store is
/// followed by the held poll instead.
const POLL: Duration = Duration::from_secs(1);

/// The shortest hold of a held poll: a shorter one asks for the version at
/// once, so the time left is slept first.
const HOLD_MIN: Duration = Duration::from_secs(1);

/// The first and the longest pause before a wait tries a server it could
/// not reach again; the pause doubles between them.
const OFFLINE_PAUSE: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(15));

/// The arguments of `cases wait`.
#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Whose turn to wait for.
    #[arg(long = "for", value_name = "SIDE", value_enum, default_value_t = Side::Agent)]
    for_: Side,

    /// Also count events written after this time, even those in the store
    /// when wait started: an RFC 3339 time, or a case id for the time that
    /// case was opened. Without it, only events that land while waiting
    /// count.
    #[arg(long, value_name = "TIME|ID")]
    since: Option<String>,

    /// Give up after this long, such as 30s or 10m: nothing on stdout, one
    /// line on stderr, exit 2. If the store could not be read at the last
    /// try before then, exit 1 with why instead. 0 waits for ever.
    #[arg(long, value_name = "DURATION", value_parser = duration::parse, default_value = "0")]
    timeout: Duration,

    /// Only this case, by its whole id. Repeat for any of them.
    #[arg(long = "id", value_name = "ID")]
    ids: Vec<String>,

    #[command(flatten)]
    filter: Filter,

    /// Pick up each answered case before printing it, as pickup does. A case
    /// that changed after wait read it is not picked up, and is printed as
    /// read, with a warning. Needs --id, --label or --worker, and refuses a
    /// blank --worker. With --worker, no --id, and no --kind that leaves
    /// out message, wait listens: it takes each message the human sends to
    /// one of its workers or labels.
    #[arg(long)]
    pickup: bool,

    /// With --pickup: who picked the cases up, such as the agent session's
    /// name.
    #[arg(long, value_name = "NAME")]
    by: Option<String>,

    /// Print each case whole, as show --json gives it without its url,
    /// rather than the short line: which case, where it stands, and its
    /// answer, park or withdraw, with all a message says.
    #[arg(long)]
    full: bool,

    /// With a wait that listens: what you are working on, one line of at
    /// most 80 characters, shown beside your worker in the human's inbox
    /// while you listen. cases doing changes it.
    #[arg(long, value_name = "TEXT", value_parser = doing::line())]
    doing: Option<String>,

    /// How long to keep collecting after the first event, so that answers
    /// given together are printed together. It stops early when a human's
    /// event on a case leaves no case it waits on still open, on the answer
    /// to a blocking case, on a withdraw, and at --timeout, which then prints
    /// what it has and exits 0, or exits 1 when all it held was messages it
    /// could not take. Messages are collected through the quiet time, so a
    /// burst of them wakes it once, until one is blocking. Default: the
    /// config file's mood, then eager.
    #[arg(long, value_name = "MOOD", value_enum)]
    mood: Option<Mood>,
}

impl Args {
    /// The wait of `cases open --wait` on the case `id` it opened: as `cases
    /// wait --id ID --since ID --pickup --by BY --timeout TIMEOUT` waits,
    /// with `by` the case's worker, or none for a case opened with none, as
    /// the skill chains the two commands.
    pub(crate) fn opened(id: String, by: Option<String>, timeout: Duration) -> Args {
        Args {
            for_: Side::Agent,
            since: Some(id.clone()),
            timeout,
            ids: vec![id],
            filter: Filter {
                kinds: Vec::new(),
                labels: Vec::new(),
                workers: Vec::new(),
            },
            pickup: true,
            by,
            full: false,
            doing: None,
            mood: None,
        }
    }
}

/// How long a wait keeps collecting after the first event that would wake it
/// (AG-18). The numbers may change; the order will not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Mood {
    /// Print as soon as an event wakes it.
    Eager,
    /// Print once nothing new has come for 10s, or 1m after the first event.
    Steady,
    /// Print once nothing new has come for 30s, or 5m after the first event.
    Patient,
}

impl Mood {
    /// How long to wait for the next event before printing, and how long
    /// after the first event to print at the latest; none when eager.
    fn linger(self) -> Option<(Duration, Duration)> {
        match self {
            Mood::Eager => None,
            Mood::Steady => Some((Duration::from_secs(10), Duration::from_secs(60))),
            Mood::Patient => Some((Duration::from_secs(30), Duration::from_secs(300))),
        }
    }
}

/// A wait's mood: `given` with `--mood`, else the config file's, else eager.
///
/// # Errors
///
/// When the config file's mood is not a mood.
pub(crate) fn chosen(given: Option<Mood>, ctx: &Ctx) -> Result<Mood, Error> {
    match (given, ctx.config.get("mood")) {
        (Some(mood), _) => Ok(mood),
        (None, Some(text)) => mood(text),
        (None, None) => Ok(Mood::Eager),
    }
}

/// The mood the config file gives as `text`.
///
/// # Errors
///
/// When `text` is not a mood.
pub(crate) fn mood(text: &str) -> Result<Mood, Error> {
    <Mood as clap::ValueEnum>::from_str(text, false).map_err(|_| {
        Error::new(format!(
            "the config file's mood: {text:?} is not eager, steady or patient"
        ))
    })
}

/// A steady or patient wait that has seen the first event that would wake
/// it, and is collecting the rest (AG-18).
#[derive(Debug)]
struct Collecting {
    /// When it saw the first event.
    first: Instant,
    /// When it last saw an event it had not seen.
    last: Instant,
    /// The events it has seen, by case and seq.
    seen: HashSet<(CaseId, u64)>,
}

impl Collecting {
    fn new(now: Instant) -> Collecting {
        Collecting {
            first: now,
            last: now,
            seen: HashSet::new(),
        }
    }

    /// Notes the events in `events` seen `now`: one not seen before starts
    /// the quiet time again.
    fn saw(&mut self, events: impl IntoIterator<Item = (CaseId, u64)>, now: Instant) {
        let before = self.seen.len();
        self.seen.extend(events);
        if self.seen.len() > before {
            self.last = now;
        }
    }

    /// When to print, given the quiet time and the cap: `quiet` after the
    /// last new event, and never later than `cap` after the first.
    fn until(&self, (quiet, cap): (Duration, Duration)) -> Instant {
        (self.last + quiet).min(self.first + cap)
    }
}

/// Whose turn a case is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum Side {
    /// A human answered, parked, resumed or withdrew the case.
    Agent,
    /// The agent opened the case, or noted or amended it after the human.
    Human,
}

impl Side {
    /// The side as `--for` spells it.
    fn as_str(self) -> &'static str {
        match self {
            Side::Agent => "agent",
            Side::Human => "human",
        }
    }

    /// The event that makes `case` this side's turn, if one does.
    fn turn(self, case: &Case) -> Option<&Event> {
        match self {
            Side::Agent => agent_turn(case),
            Side::Human => human_turn(case),
        }
    }
}

/// The event that makes `case` the agent's turn, if one does: its last
/// event, when that is a human answer, park, resume or withdraw. Once the
/// agent picks up, notes, amends, closes or withdraws, it is not, and nor is
/// a message the human takes back while it is sent, which no agent had. When
/// a message is a listening wait's turn is [`Listening`]'s to say.
fn agent_turn(case: &Case) -> Option<&Event> {
    let last = case.events().last()?;
    (last.author == Author::Human
        && matches!(
            last.event(),
            EventType::Answer | EventType::Park | EventType::Resume | EventType::Withdraw
        )
        && last.from != Some(State::Sent))
    .then_some(last)
}

/// The event that makes `case` the human's turn, if one does: the case is
/// open and its last event is the agent's. An amend changes a case that was
/// waiting already, so the event is the agent's event before any amends at
/// the end; an amend after a human event, such as a resume, is the event
/// itself.
fn human_turn(case: &Case) -> Option<&Event> {
    let (mut event, before) = case.events().split_last()?;
    if case.state() != State::Open || event.author != Author::Agent {
        return None;
    }
    for previous in before.iter().rev() {
        if event.event() != EventType::Amend || previous.author != Author::Agent {
            break;
        }
        event = previous;
    }
    Some(event)
}

/// A case whose turn it is, as wait found it.
#[derive(Debug)]
struct Turn {
    key: Key,
    case: Case,
    /// The time of the event that made it the turn, if its record has one.
    at: Option<Time>,
    /// Whether that event is new to this wait: written since its first read
    /// of the store, or after `--since`.
    fresh: bool,
    /// Whether wait took the case, a message, before printing anything: its
    /// pickup is written already.
    taken: bool,
}

/// A case as wait prints it: short, or with `--full` as `show --json`
/// prints it without its url; then whether the event that made it the turn
/// is new to this wait, and the `--since` for the next wait. That is the
/// latest time among the events that made the printed cases the turn, or the
/// `--since` given if it is later, so the next wait does not wake again on
/// what this one printed.
#[derive(Debug, Serialize)]
struct Line<'a> {
    #[serde(flatten)]
    case: Shown<'a>,
    fresh: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_since: Option<Time>,
}

/// The case in a line.
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum Shown<'a> {
    Short(Box<Short<'a>>),
    Full(Box<CaseJson<'a>>),
}

/// What an agent acts on when a case is its turn (AG-04): which case, where
/// it stands, and the human's answer, park or withdraw. A message is the
/// human's instruction, so its line also gives all the human wrote in it.
/// The rest is `show`'s, or `--full`'s.
#[derive(Debug, Serialize)]
struct Short<'a> {
    id: String,
    state: &'static str,
    kind: &'static str,
    /// A message's only.
    #[serde(skip_serializing_if = "Option::is_none")]
    urgency: Option<&'static str>,
    title: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    body: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    context: &'a str,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    links: &'a [String],
    #[serde(skip_serializing_if = "str::is_empty")]
    re: &'a str,
    /// A briefing's only: whether its work has landed.
    #[serde(skip_serializing_if = "Option::is_none")]
    landed: Option<bool>,
    /// A briefing's left-out items, which its answer's `file` numbers from 1.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    left_out: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<&'a Answer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    park: Option<&'a Park>,
    /// The withdraw's record, whose reason may say what to do instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    withdraw: Option<&'a Withdraw>,
    revision: u64,
    amend_seq: u64,
}

impl<'a> Short<'a> {
    fn new(key: Key, case: &'a Case) -> Short<'a> {
        let message = case.kind() == Kind::Message;
        let mine = |text: &'a str| if message { text } else { "" };
        Short {
            id: key.to_string(),
            state: case.state().as_str(),
            kind: case.kind().as_str(),
            urgency: message.then(|| case.urgency().as_str()),
            title: case.title(),
            body: mine(case.body()),
            context: mine(case.context()),
            links: if message { case.links() } else { &[] },
            re: mine(case.re()),
            landed: (case.kind() == Kind::Briefing).then(|| case.landed()),
            left_out: case.left_out(),
            answer: case.answer(),
            park: case.park(),
            withdraw: withdrawn(case),
            revision: case.revision(),
            amend_seq: case.amend_seq(),
        }
    }
}

/// The record of the withdraw that ended `case`, when it is withdrawn.
fn withdrawn(case: &Case) -> Option<&Withdraw> {
    if case.state() != State::Withdrawn {
        return None;
    }
    case.events()
        .iter()
        .rev()
        .find_map(|event| match &event.record {
            Record::Withdraw(withdraw) => Some(withdraw),
            _ => None,
        })
}

/// Waits until a case is the turn of the side asked for because of an event
/// new to this wait, then prints every case that is that side's turn and
/// matches the filters, one JSON object to a line.
pub(crate) fn run(args: &Args, ctx: &mut Ctx) -> Result<(), Error> {
    check_pickup(args)?;
    let ids = args
        .ids
        .iter()
        .map(|id| ctx::exact(id))
        .collect::<Result<Vec<Key>, Error>>()?;
    let since = match &args.since {
        Some(text) => since(ctx, text)?,
        None => None,
    };
    let mood = chosen(args.mood, ctx)?;
    // Held until wait has printed what it picked up. A store not there yet
    // gets no directory of locks either, as a wait makes nothing (ST-08), so
    // a pickup wait started before the store's first open takes none.
    let _held = match ctx.target.path() {
        Some(store) if args.pickup && store.exists() => {
            Some(lock::take(store, &scopes(args, &ids))?)
        }
        // A remote store's waits are on other computers too: no lock here
        // could tell of them.
        _ => None,
    };
    // A forwarded store's are taken on its own machine, by its dial-stdio,
    // and held there while this wait's connection for them is open and it
    // renews their lease. A wait whose lease may have run out stops before
    // the far side lets them go, rather than wait on unlocked. One that
    // ends, however it ends, lets them go there at once: the far side keeps
    // them past a connection that ends without that, until the lease runs
    // out.
    let held_there = match &ctx.store {
        AnyStore::Forward(forwarded) if args.pickup => Some(forwarded.hold(&scopes(args, &ids))?),
        _ => None,
    };
    let far = held_there.as_ref();
    let turns = wait(args, ctx, &ids, since, mood, far)?;
    print(args, ctx, since, turns, far)
}

/// What a pickup wait locks: each worker it was given or, with none, each
/// label, and each id. A label is shared by the workers that listen on it,
/// and the first session to take a message to it has it (AG-16), so a wait
/// with a worker leaves its labels unlocked.
fn scopes(args: &Args, ids: &[Key]) -> Vec<(&'static str, String)> {
    let named: Vec<(&'static str, String)> = if args.filter.workers.is_empty() {
        let labels = args.filter.labels.iter();
        labels.map(|label| ("label", label.clone())).collect()
    } else {
        let workers = args.filter.workers.iter();
        workers.map(|worker| ("worker", worker.clone())).collect()
    };
    let ids = ids.iter().map(|id| ("id", id.to_string()));
    named.into_iter().chain(ids).collect()
}

/// Refuses --by without --pickup, --doing where wait does not listen, and
/// --pickup where it has nothing to pick up or could pick up other agents'
/// cases (AG-05). A blank --worker, as `"$CASES_WORKER"` gives when the
/// variable is not set, matches every case opened without a worker, so it
/// does not name the agent's own cases.
fn check_pickup(args: &Args) -> Result<(), Error> {
    let refusal = if args.by.is_some() && !args.pickup {
        "--by needs --pickup"
    } else if args.doing.is_some() && !listens(args) {
        "--doing needs a wait that listens for messages: --pickup and --worker, with no --id, \
         and no --kind that leaves out message"
    } else if !args.pickup {
        return Ok(());
    } else if args.for_ == Side::Human {
        "--pickup is only for --for agent: a case waiting on the human has no answer to pick up"
    } else if args.filter.workers.iter().any(|w| w.trim().is_empty()) {
        "--pickup refuses a blank --worker: it would pick up every case opened without a \
         worker, other agents' included"
    } else if args.filter.labels.iter().any(|l| l.trim().is_empty()) {
        "--pickup refuses a blank --label: no case or message has one, so it names none of \
         your own"
    } else if args.ids.is_empty() && args.filter.labels.is_empty() && args.filter.workers.is_empty()
    {
        "--pickup needs --id, --label or --worker, so that it picks up only your own cases"
    } else {
        return Ok(());
    };
    Err(Error::new(refusal))
}

/// The time `--since` gives: an RFC 3339 time, or a case id for the time
/// that case was opened, `None` when its open has none.
fn since(ctx: &Ctx, text: &str) -> Result<Option<Time>, Error> {
    if let Ok(at) = text.parse::<Time>() {
        return Ok(Some(at));
    }
    let key = ctx::exact(text).map_err(|_| {
        Error::new(format!(
            "--since {text:?} is neither an RFC 3339 time nor a case id"
        ))
    })?;
    let case = ctx
        .case(key)
        .map_err(|error| Error::new(format!("--since {text:?}: {error}")))?;
    Ok(case.opened_at())
}

/// A case as wait tells cases apart: its key, and when it was opened. A store
/// thrown away and made again at the path while wait runs gives its cases the
/// keys the old store's had, from 1, so a key alone could name another case.
type CaseId = (Key, Option<Time>);

/// What wait's first read of the store found.
#[derive(Debug, Default)]
struct First {
    /// Its events, by case and seq: none of them is new by appearing.
    events: HashSet<(CaseId, u64)>,
    /// The case each `--id` names, by its key: the one wait first found with
    /// that key, and not a case a store made again since gives the same key,
    /// which is another agent's (AG-05).
    named: HashMap<Key, CaseId>,
}

impl First {
    /// What `cases` holds, and the cases in it that `ids` names.
    fn read(cases: &Cases, ids: &[Key]) -> First {
        let mut first = First::default();
        for (key, case) in cases {
            let Ok(case) = case else { continue };
            let id = (*key, case.opened_at());
            first
                .events
                .extend(case.events().iter().map(|event| (id, event.seq)));
            if ids.contains(key) {
                first.named.insert(*key, id);
            }
        }
        first
    }
}

/// Reads the store, every [`POLL`] for a local one and as its held poll
/// says it changed for a remote one, until a case that matches is the turn of
/// the side asked for because of an event new to this wait, and gives every
/// case that matches and is that side's turn then. The events in the store
/// at the first read are not new, unless they are after `since`; every event
/// of a store that is not there yet at the first read, or is made again
/// after it, is. A wait that listens also records itself as listening, and
/// wakes on each message it takes.
///
/// A steady or patient `mood` takes the messages sent to it only when it
/// prints, so that a wait killed while it collects leaves them sent for the
/// next wait, however it is killed. It reads on after that first new event, and
/// gives the cases once the first of these comes: its quiet time with no
/// event new to it, its cap after the first, a human's event on a case that
/// leaves no case it waits on still open, the answer to a blocking case or a
/// withdraw among the new events, a blocking message it holds, or the
/// timeout (AG-18). Other messages do not end it early: more can come
/// whatever is open.
///
/// An event is judged new by its appearing, not by its time alone, since a
/// record can give a time well before it was stored.
///
/// On a remote store, no request or retry goes past the timeout. After a
/// first read, a server that cannot be reached, or answers 429, 502, 503 or
/// 504, is waited out until the timeout, or the end of a lingering wait's
/// collecting, and said once on stderr; a first read that fails fails the
/// wait at once, so a wrong store is not waited on. A wait with nothing
/// collected whose last try before its timeout failed ends with that
/// failure, not as a timeout, which says only that nothing came.
///
/// A pickup wait on a forwarded store checks its locks there, `far`, before
/// each read and each message it takes, and holds no poll and pauses no
/// longer than they are held for. Once they may have been let go it takes
/// nothing more: it gives the messages it took, or fails with none.
fn wait(
    args: &Args,
    ctx: &Ctx,
    ids: &[Key],
    since: Option<Time>,
    mood: Mood,
    far: Option<&FarLocks>,
) -> Result<Vec<Turn>, Error> {
    let db = &ctx.store;
    let deadline = deadline(args.timeout);
    db.until(deadline);
    let asked = Asked {
        args,
        ctx,
        ids,
        since,
        mood,
        far,
        deadline,
    };
    let mut offline = Offline::default();
    let mut poller = db.poller();
    let none = Cases::new();
    let mut first = None;
    let mut warned = HashSet::new();
    let mut unfolded = HashMap::new();
    let mut listening = Listening::of(args, far);
    // The messages this wait took: a later read finds them picked up, so
    // they are kept here until the wait gives its cases.
    let mut taken: Vec<Turn> = Vec::new();
    let mut gathered = Gathered::default();
    loop {
        if let Some(error) = lapsed(far) {
            return stop(taken, error);
        }
        let read = asked.read(
            &mut poller,
            &none,
            first.is_some(),
            gathered.collecting.as_ref(),
            &mut offline,
        );
        let cases = match read {
            Ok(Some(cases)) => cases,
            Ok(None) => continue,
            Err(error) => {
                let failed = asked.failed(error, &mut gathered, listening.as_ref(), &mut warned);
                if let ControlFlow::Break(end) = failed {
                    return end;
                }
                continue;
            }
        };
        let looked = asked.look(
            cases,
            &mut first,
            &mut listening,
            &mut taken,
            &mut warned,
            &mut unfolded,
        );
        let found = match looked {
            Ok(found) => found,
            Err(error) => return stop(taken, error),
        };
        let woke = found.wakes(&taken);
        if woke && asked.done(&mut gathered.collecting, &found, &taken) {
            let finished = asked.finish(found, listening.as_ref(), &mut taken, &mut warned);
            if let ControlFlow::Break(end) = finished {
                return end;
            }
            continue;
        }
        gathered.note(woke, found);
        if asked.settling(listening.as_ref()) {
            continue;
        }
        if let Err(error) = asked.rest(&poller, gathered.collecting.as_ref(), &mut offline) {
            let failed = asked.failed(error, &mut gathered, listening.as_ref(), &mut warned);
            if let ControlFlow::Break(end) = failed {
                return end;
            }
        }
    }
}

/// What a lingering wait has gathered from its reads.
#[derive(Debug, Default)]
struct Gathered {
    /// It has seen the first event that would wake it, and collects the
    /// rest.
    collecting: Option<Collecting>,
    /// What it collected at its last read, and the messages it means to take
    /// when it prints: what it has, should its timeout pass while the store
    /// cannot be read.
    collected: Vec<Turn>,
    held: Vec<(Key, Case)>,
}

impl Gathered {
    /// Keeps what a read `found`, which did not end the wait, and which `woke`
    /// it or did not.
    fn note(&mut self, woke: bool, found: Found) {
        // What it was collecting has gone, such as a case another wait
        // picked up or a message another session took first: it waits as it
        // did before the first event.
        if !woke {
            self.collecting = None;
        }
        self.held = if self.collecting.is_some() {
            let pending = found.pending.iter();
            pending.map(|&(key, case)| (key, case.clone())).collect()
        } else {
            Vec::new()
        };
        self.collected = if self.collecting.is_some() {
            found.give(Vec::new())
        } else {
            Vec::new()
        };
    }
}

/// When a wait with `timeout` gives up, if it does: a timeout of 0, or one
/// too long to add to the clock, waits for ever.
fn deadline(timeout: Duration) -> Option<Instant> {
    (!timeout.is_zero())
        .then(|| Instant::now().checked_add(timeout))
        .flatten()
}

/// What a wait was asked: its flags, the cases its `--id`s name, the time
/// `--since` gives, its mood, a pickup wait's locks on the far side of a
/// forwarded store, `far`, and when it gives up, if it does.
struct Asked<'a> {
    args: &'a Args,
    ctx: &'a Ctx,
    ids: &'a [Key],
    since: Option<Time>,
    mood: Mood,
    far: Option<&'a FarLocks>,
    deadline: Option<Instant>,
}

/// What a read of the store gives a wait, beside the messages it took.
struct Found<'c> {
    /// Each case that matches and is the side's turn, with the event that
    /// makes it so, and whether that event is new to this wait.
    turns: Vec<(Key, &'c Case, &'c Event, bool)>,
    /// The messages it took that the human has withdrawn since, while the
    /// withdraw is new (AG-04).
    withdrawn: Vec<Turn>,
    /// The sent messages for a lingering wait, which it takes only when it
    /// prints, so that one killed while it collects has taken nothing.
    pending: Vec<(Key, &'c Case)>,
    /// Whether a case this wait waits on is still open, so that another
    /// answer can come.
    open: bool,
}

impl Asked<'_> {
    /// The store as `poller`'s next read finds it: `none`, no cases, when
    /// it is not there yet (ST-08), or nothing, for the wait to read again,
    /// when a read after the first, as `read_before` says this is, fails in
    /// a way [`Offline`] rides out. A wait `collecting` rides it out no
    /// longer than its linger, so that it gives what it has then (AG-18).
    ///
    /// # Errors
    ///
    /// When the read fails for good, or the timeout, or the linger of a
    /// wait collecting, passes while a failing store is ridden out: see
    /// [`Offline::ended`].
    fn read<'p>(
        &self,
        poller: &'p mut Poller,
        none: &'p Cases,
        read_before: bool,
        collecting: Option<&Collecting>,
        offline: &mut Offline,
    ) -> Result<Option<&'p Cases>, Error> {
        match poller.poll() {
            Ok(cases) => {
                offline.reached();
                Ok(Some(cases))
            }
            // The store is not there yet: wait for it (ST-08).
            Err(error) if error.is_missing() => Ok(Some(none)),
            Err(error) if read_before && error.is_transient() => {
                let until = until(self.deadline, self.mood, collecting);
                offline.pause(&error, until, collecting.is_some(), self.args, self.far)?;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// What `cases`, the store as a read found it, holds for this wait. A
    /// message it takes, it adds to `taken`, owing it to the far side's
    /// locks while it writes the pickup, when it holds them.
    ///
    /// # Errors
    ///
    /// When a pickup wait's locks on the far side may have been let go.
    fn find<'c>(
        &self,
        listening: Option<&Listening>,
        first: &mut First,
        cases: &'c Cases,
        taken: &mut Vec<Turn>,
        warned: &mut HashSet<String>,
    ) -> Result<Found<'c>, Failure> {
        let mut found = Found {
            turns: Vec::new(),
            withdrawn: Vec::new(),
            pending: Vec::new(),
            open: false,
        };
        for (key, case) in cases {
            let Ok(case) = case else { continue };
            // A message is this wait's only when it listens, and then by
            // whom it is sent to or who took it, not by the filters.
            if case.kind() == Kind::Message {
                if let Some(listening) = listening {
                    if listening.is_unknown(*key) || listening.moved_on(*key, case) {
                        // Its key is owed already, as one that may be picked
                        // up, since the pickup went unknown; the far side's
                        // locks are checked first. Still sent, it stays
                        // owed so until the take again: the pickup may land
                        // yet. A later read that finds it moved on, not to a
                        // pickup by this wait's name, settles it here: owed
                        // no more.
                        let writing = self.far.map(FarLocks::write).transpose()?;
                        let turn = listening.recovered(*key, case);
                        if let Some(turn) = turn {
                            owe(writing.as_ref(), listening, *key, true);
                            taken.push(turn);
                            continue;
                        }
                        // Named on stderr, when it moved on past the pickup,
                        // with no write under the locks on its way, so that
                        // a stderr nobody reads does not keep a signal from
                        // letting go of them. Named, it is owed no more,
                        // even when the locks lapse before the take below;
                        // still sent, it is owed until that take settles it.
                        drop(writing);
                        // Held while it names it, so that a signal names it
                        // once: here, or at the signal, as owed still. The
                        // signal lets go of the locks before it takes this.
                        let mut owed = self.far.map(FarLocks::owed);
                        listening.say();
                        if !listening.is_retrying(*key)
                            && let Some(owed) = &mut owed
                        {
                            owed.forget(*key);
                        }
                    }
                    // One left to be named at the end, as a pickup by this
                    // wait's name may have taken it, or named already, is
                    // not printed, nor is a withdraw of it: the agent never
                    // saw it.
                    if (listening.is_retrying(*key) && case.state() != State::Sent)
                        || listening.named.borrow().contains(key)
                    {
                        continue;
                    }
                    if self.mood.linger().is_some()
                        && case.state() == State::Sent
                        && listening.is_for(case)
                    {
                        found.pending.push((*key, case));
                        continue;
                    }
                    let writing = self.far.map(FarLocks::write).transpose()?;
                    let turn = listening.message(self.ctx, first, self.since, *key, case, warned);
                    let took = turn.as_ref().is_some_and(|turn| turn.taken);
                    owe(writing.as_ref(), listening, *key, took);
                    drop(writing);
                    listening.say();
                    if let Some(turn) = turn {
                        if turn.taken {
                            taken.push(turn);
                        } else {
                            found.withdrawn.push(turn);
                        }
                    }
                }
                continue;
            }
            if !self.matches(first, *key, case) {
                continue;
            }
            found.open |= case.state() == State::Open;
            if let Some((event, fresh)) = self.turn_of(first, *key, case) {
                found.turns.push((*key, case, event, fresh));
            }
        }
        Ok(found)
    }

    /// Takes the messages `pending` for a lingering wait that is printing,
    /// each at the revision it was read at, adding those it took to `taken`.
    /// One another session took first, or the human edited or withdrew since
    /// the read, is passed over. At the first that the store or the far
    /// side's locks would not have, it stops, as the next would meet the
    /// same, and gives why: the rest stay sent for the next wait. A lapse of
    /// the locks is said on stderr when messages it took will be printed. A
    /// message whose pickup is of unknown outcome is left for a read to
    /// settle, and that is the failure given, when no other is.
    fn take_pending<'c>(
        &self,
        listening: Option<&Listening>,
        pending: impl IntoIterator<Item = (Key, &'c Case)>,
        taken: &mut Vec<Turn>,
        warned: &mut HashSet<String>,
    ) -> Option<Error> {
        let listening = listening?;
        let mut unsettled = None;
        for (key, case) in pending {
            // Its pickup may be stored: taking it again would call it not
            // taken. The next read settles it.
            if let Some((_, why)) = listening.unknown.borrow().get(&key) {
                unsettled = Some(Error::new(why.clone()));
                continue;
            }
            let writing = match self.far.map(FarLocks::write).transpose() {
                Ok(writing) => writing,
                Err(error) => {
                    if !taken.is_empty() {
                        ctx::warn(format_args!("{error}"));
                    }
                    return Some(error.into());
                }
            };
            let result = listening.take(self.ctx, key, case, warned);
            owe(
                writing.as_ref(),
                listening,
                key,
                matches!(result, Ok(Some(_))),
            );
            drop(writing);
            listening.say();
            match result {
                Ok(Some(turn)) => taken.push(turn),
                Ok(None) => {}
                Err(error) => return Some(error),
            }
        }
        unsettled
    }

    /// Warns of what is wrong in `cases`, the store as a read found it,
    /// records a wait `listening` when a heartbeat is due, notes the wait's
    /// `first` read, and gives what `cases` holds for it.
    ///
    /// # Errors
    ///
    /// As [`Asked::find`].
    fn look<'c>(
        &self,
        cases: &'c Cases,
        first: &mut Option<First>,
        listening: &mut Option<Listening>,
        taken: &mut Vec<Turn>,
        warned: &mut HashSet<String>,
        unfolded: &mut HashMap<Key, (String, String)>,
    ) -> Result<Found<'c>, Failure> {
        let db = &self.ctx.store;
        warn_once(db, cases, warned, unfolded);
        if let Some(listening) = listening {
            listening.beat(db, warned);
        }
        let first = first.get_or_insert_with(|| First::read(cases, self.ids));
        self.find(listening.as_ref(), first, cases, taken, warned)
    }

    /// Ends a wait that `found` what it was waiting for, once it has taken
    /// the messages it held, with its cases or, past its timeout, why it
    /// could not take them. It goes on, to read again, when it has nothing
    /// to give yet.
    fn finish(
        &self,
        found: Found,
        listening: Option<&Listening>,
        taken: &mut Vec<Turn>,
        warned: &mut HashSet<String>,
    ) -> ControlFlow<Result<Vec<Turn>, Error>> {
        let failure = self.take_pending(listening, found.pending.iter().copied(), taken, warned);
        if !taken.is_empty() || found.woke() {
            return ControlFlow::Break(Ok(found.give(mem::take(taken))));
        }
        if let Some(error) = failure.filter(|_| self.past_deadline()) {
            return ControlFlow::Break(Err(error));
        }
        // It took none of the messages it held: one was edited since the
        // read, or the store failed. A failed write leaves the version
        // as it was, so a held poll would not wake on it: it reads again
        // soon, still at the end of its quiet time.
        thread::sleep(held_for(self.far).map_or(POLL, |held| held.min(POLL)));
        ControlFlow::Continue(())
    }

    /// Whether a pickup's outcome is unknown with time left, after sleeping
    /// until the read that settles it. A pickup that was not stored leaves
    /// the version as it was, so a held poll would not wake on it: the next
    /// read settles it.
    fn settling(&self, listening: Option<&Listening>) -> bool {
        if !self.past_deadline() && listening.is_some_and(Listening::unsettled) {
            thread::sleep(held_for(self.far).map_or(POLL, |held| held.min(POLL)));
            return true;
        }
        false
    }

    /// The end of a wait whose read of the store, or held poll, failed with
    /// `error`, as [`Asked::give_up`] says, from what it has `gathered`,
    /// which is empty after. A wait that goes on no longer collects.
    fn failed(
        &self,
        error: Error,
        gathered: &mut Gathered,
        listening: Option<&Listening>,
        warned: &mut HashSet<String>,
    ) -> ControlFlow<Result<Vec<Turn>, Error>> {
        let (had, messages) = (
            mem::take(&mut gathered.collected),
            mem::take(&mut gathered.held),
        );
        match self.give_up(error, had, &messages, listening, warned) {
            Ok(Some(turns)) => ControlFlow::Break(Ok(turns)),
            Ok(None) => {
                gathered.collecting = None;
                ControlFlow::Continue(())
            }
            Err(error) => ControlFlow::Break(Err(error)),
        }
    }

    /// Whether the timeout has passed, if there is one.
    fn past_deadline(&self) -> bool {
        left(self.deadline).is_some_and(|left| left.is_zero())
    }

    /// The end of a wait whose read of the store, or held poll, failed with
    /// `error`. A timeout gives what the wait `collected` at its last read,
    /// and what it can take of the `messages` it held, both empty unless it
    /// was collecting (AG-18). With nothing to give, it goes on waiting,
    /// `None`, while it has time left: its messages are still sent. At the
    /// timeout it ends with why it could not take them, or with `error`.
    /// Any other failure is `error`: a wait collecting has taken nothing, so
    /// nothing is lost, and the next wait finds the same cases.
    fn give_up(
        &self,
        error: Error,
        collected: Vec<Turn>,
        messages: &[(Key, Case)],
        listening: Option<&Listening>,
        warned: &mut HashSet<String>,
    ) -> Result<Option<Vec<Turn>>, Error> {
        if error.status() != Status::Timeout {
            return Err(error);
        }
        let mut taken = Vec::new();
        let pending = messages.iter().map(|(key, case)| (*key, case));
        let failure = self.take_pending(listening, pending, &mut taken, warned);
        if !collected.is_empty() || !taken.is_empty() {
            return Ok(Some(collected.into_iter().chain(taken).collect()));
        }
        if self.past_deadline() {
            let unsettled = listening.and_then(Listening::unsettled_failure);
            return Err(failure.or(unsettled).unwrap_or(error));
        }
        Ok(None)
    }

    /// Whether `case`, by its `key`, is one this wait waits on: one its
    /// `--id`s name, if it has any, that its filters match. An id names the
    /// case found with its key at the first read or, when there was none
    /// then, such as in a store not there yet, the first case found with it
    /// since.
    fn matches(&self, first: &mut First, key: Key, case: &Case) -> bool {
        let id = (key, case.opened_at());
        let named = self.ids.contains(&key) && *first.named.entry(key).or_insert(id) == id;
        (self.ids.is_empty() || named) && self.args.filter.matches(case)
    }

    /// The event that makes `case`, by its `key`, the side's turn, and
    /// whether it is new to this wait: not in its first read, or after
    /// `--since`. A case the human withdrew is the agent's turn once: while
    /// the withdraw is new (AG-04).
    fn turn_of<'c>(&self, first: &First, key: Key, case: &'c Case) -> Option<(&'c Event, bool)> {
        let event = self.args.for_.turn(case)?;
        let id = (key, case.opened_at());
        let fresh = !first.events.contains(&(id, event.seq))
            || self
                .since
                .is_some_and(|since| event.at().is_some_and(|at| at > since));
        (event.event() != EventType::Withdraw || fresh).then_some((event, fresh))
    }

    /// Whether a wait that woke on what it `found` and `taken` gives its
    /// cases now: an eager one at once; one that lingers, which notes in
    /// `collecting` what it saw, once its linger ends, an event on a case
    /// left nothing it waits on open, something urgent came, or the timeout
    /// passed (AG-18).
    fn done(&self, collecting: &mut Option<Collecting>, found: &Found, taken: &[Turn]) -> bool {
        let Some(linger) = self.mood.linger() else {
            return true;
        };
        let now = Instant::now();
        let collecting = collecting.get_or_insert_with(|| Collecting::new(now));
        let seen = |turn: &Turn| {
            let seq = turn.case.events().last().map_or(0, |event| event.seq);
            ((turn.key, turn.case.opened_at()), seq)
        };
        collecting.saw(
            found
                .turns
                .iter()
                .filter(|&&(.., fresh)| fresh)
                .map(|&(key, case, event, _)| ((key, case.opened_at()), event.seq))
                .chain(taken.iter().chain(&found.withdrawn).map(seen))
                .chain(found.pending.iter().map(|&(key, case)| {
                    let seq = case.events().last().map_or(0, |event| event.seq);
                    ((key, case.opened_at()), seq)
                })),
            now,
        );
        // Only a pickup whose lost answer it found stored is taken before
        // the print: that message is the wait's already, so it says so now.
        !taken.is_empty()
            || found.urgent()
            || found
                .pending
                .iter()
                .any(|&(_, case)| case.urgency() == Urgency::Blocking)
            || found.finished()
            || collecting.until(linger) <= now
            || self.deadline.is_some_and(|deadline| deadline <= now)
    }

    /// Waits until the next read: a remote or forwarded store's held poll
    /// says it changed, or a local store's [`POLL`] passes, no longer than a
    /// pickup wait's locks on the far side are held for. A wait `collecting`
    /// stops at the end of its linger, or the timeout, whichever is first;
    /// one that is not stops only at the timeout.
    ///
    /// # Errors
    ///
    /// When the timeout passes with nothing collected, or a held poll fails
    /// for good.
    fn rest(
        &self,
        poller: &Poller,
        collecting: Option<&Collecting>,
        offline: &mut Offline,
    ) -> Result<(), Error> {
        let db = &self.ctx.store;
        let until = until(self.deadline, self.mood, collecting);
        if let (true, Some(version)) = (db.follows(), poller.version()) {
            let followed = follow(
                db,
                &version,
                until,
                collecting.is_some(),
                self.args,
                offline,
                self.far,
            );
            return match followed {
                // Its linger has ended: the next read gives the cases.
                Err(error) if collecting.is_some() && error.status() == Status::Timeout => Ok(()),
                result => result,
            };
        }
        let mut pause = POLL;
        if let Some(held) = held_for(self.far) {
            pause = pause.min(held);
        }
        if let Some(left) = left(until) {
            if left.is_zero() && collecting.is_none() {
                return Err(timed_out(self.args));
            }
            pause = pause.min(left);
        }
        thread::sleep(pause);
        Ok(())
    }
}

impl Found<'_> {
    /// Whether the wait, with the messages it `taken`, has something to
    /// wake for.
    fn wakes(&self, taken: &[Turn]) -> bool {
        !taken.is_empty() || self.woke() || !self.pending.is_empty()
    }

    /// Whether it wakes the wait: a message withdrawn, or a turn new to it.
    fn woke(&self) -> bool {
        !self.withdrawn.is_empty() || self.turns.iter().any(|&(.., fresh)| fresh)
    }

    /// Whether an event on a case new to the wait left none it waits on
    /// open, so that no more answers can come. Messages alone are not: more
    /// of them can come whatever is open.
    fn finished(&self) -> bool {
        !self.open && self.turns.iter().any(|&(.., fresh)| fresh)
    }

    /// Whether it ends a lingering wait at once: the agent cannot go on
    /// without a blocking case's answer, and the sooner it hears of a
    /// withdraw, the less work it throws away.
    fn urgent(&self) -> bool {
        !self.withdrawn.is_empty()
            || self.turns.iter().any(|&(_, case, event, fresh)| {
                fresh
                    && (event.event() == EventType::Withdraw
                        || event.event() == EventType::Answer
                            && case.urgency() == Urgency::Blocking)
            })
    }

    /// The cases it gives, with the messages the wait `taken`. A message
    /// taken and then withdrawn while collecting is given withdrawn.
    fn give(self, taken: Vec<Turn>) -> Vec<Turn> {
        let keys: HashSet<Key> = self.withdrawn.iter().map(|turn| turn.key).collect();
        self.turns
            .into_iter()
            .map(|(key, case, event, fresh)| Turn {
                key,
                case: case.clone(),
                at: event.at(),
                fresh,
                taken: false,
            })
            .chain(self.withdrawn)
            .chain(taken.into_iter().filter(|turn| !keys.contains(&turn.key)))
            .collect()
    }
}

/// When a wait in `mood` stops waiting on the store: once it is
/// `collecting`, at the end of its linger or the `deadline`, whichever is
/// first; before that, at the `deadline`, if there is one.
fn until(
    deadline: Option<Instant>,
    mood: Mood,
    collecting: Option<&Collecting>,
) -> Option<Instant> {
    match (collecting, mood.linger()) {
        (Some(collecting), Some(linger)) => {
            let until = collecting.until(linger);
            Some(deadline.map_or(until, |deadline| deadline.min(until)))
        }
        _ => deadline,
    }
}

/// The time left before `deadline`, if there is one.
fn left(deadline: Option<Instant>) -> Option<Duration> {
    deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()))
}

/// Why a pickup wait's locks on the far side, `far`, may have been let go,
/// once they may have.
fn lapsed(far: Option<&FarLocks>) -> Option<Failure> {
    far.and_then(|far| far.check().err())
}

/// How long a pickup wait's locks on the far side, `far`, are held for
/// still, if they are on a lease: none once they may have been let go,
/// which the wait's next turn finds.
fn held_for(far: Option<&FarLocks>) -> Option<Duration> {
    far.and_then(|far| far.left().unwrap_or(Some(Duration::ZERO)))
}

/// The end of a pickup wait whose locks on the far side may have been let
/// go, `error`: the messages it `taken` already, which were taken while it
/// held them and no later wait takes again (AG-16), or, with none, `error`.
fn stop(taken: Vec<Turn>, error: Failure) -> Result<Vec<Turn>, Error> {
    if taken.is_empty() {
        return Err(error.into());
    }
    ctx::warn(format_args!("{error}"));
    Ok(taken)
}

/// The error of a wait whose timeout passed with nothing to report.
fn timed_out(args: &Args) -> Error {
    Error::with_status(
        Status::Timeout,
        format!(
            "no case needed the {} within {:?}",
            args.for_.as_str(),
            args.timeout
        ),
    )
}

/// Holds polls on a remote or forwarded store, each up to [`HOLD_MAX`] and never past the
/// deadline, until its version is not `version`. A hold too short to make
/// is slept, and the version asked for at once at its end. A failure the
/// next try may not have is waited out, as [`Offline`] says, by a wait
/// `collecting` or not. No hold goes past the time a pickup wait's locks on
/// the far side, `far`, are held for.
///
/// # Errors
///
/// When the deadline passes first, or a poll fails for good. A wait with
/// nothing collected whose last try failed tries once more at the deadline,
/// so that a store back since is not reported as failing, and ends as
/// [`Offline::ended`] says. Once the locks may have been let go, it ends at
/// once, as if the version had changed, so that the wait's next turn finds
/// it.
fn follow(
    db: &AnyStore,
    version: &Version,
    deadline: Option<Instant>,
    collecting: bool,
    args: &Args,
    offline: &mut Offline,
    far: Option<&FarLocks>,
) -> Result<(), Error> {
    loop {
        if lapsed(far).is_some() {
            return Ok(());
        }
        let held = held_for(far);
        let left = left(deadline);
        if left.is_some_and(|left| left.is_zero()) && (collecting || offline.failing.is_none()) {
            return Err(timed_out(args));
        }
        let hold = left.map_or(HOLD_MAX, |left| left.min(HOLD_MAX));
        let hold = held.map_or(hold, |held| hold.min(held));
        if hold < HOLD_MIN {
            thread::sleep(hold);
        }
        match db.changes(version, hold) {
            Ok(now) => {
                offline.reached();
                if now != *version {
                    return Ok(());
                }
            }
            Err(error) if error.is_transient() => {
                offline.pause(&error, deadline, collecting, args, far)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// How a wait rides out a server it read once and cannot reach now: it
/// says so once, on stderr, and tries again after a pause that grows from
/// the first of [`OFFLINE_PAUSE`] to the second, or the server's
/// `Retry-After` when longer, but never past the deadline.
#[derive(Debug, Default)]
struct Offline {
    said: bool,
    pause: Duration,
    /// What the last try that says anything of the store failed with, while
    /// the store has not answered since.
    failing: Option<String>,
}

impl Offline {
    /// The server answered: the next pause is the first again.
    fn reached(&mut self) {
        self.pause = Duration::ZERO;
        self.failing = None;
    }

    /// The error that ends a wait whose time has run out. One `collecting`
    /// times out, and gives what it has. One that is not gives the failure
    /// [`Offline::pause`] kept, if any: the store could not say whether
    /// anything came, so it is not the timeout that says nothing did.
    fn ended(&self, collecting: bool, args: &Args) -> Error {
        match &self.failing {
            Some(failure) if !collecting => Error::new(failure.clone()),
            _ => timed_out(args),
        }
    }

    /// Says `error` once in the wait, and what ends the wait if the store
    /// stays out of reach: the deadline, or the end of its collecting when
    /// it is `collecting`. Then pauses before the next try, for no longer
    /// than a pickup wait's locks on the far side, `far`, are held for.
    ///
    /// # Errors
    ///
    /// When the deadline has passed, as [`Offline::ended`] says. Once the
    /// locks may have been let go, it does not pause, so that the wait's
    /// next turn finds it.
    fn pause(
        &mut self,
        error: &Failure,
        deadline: Option<Instant>,
        collecting: bool,
        args: &Args,
        far: Option<&FarLocks>,
    ) -> Result<(), Error> {
        if lapsed(far).is_some() {
            return Ok(());
        }
        let held = held_for(far);
        let left = left(deadline);
        let out_of_time = left.is_some_and(|left| left.is_zero());
        // No answer by the deadline may be the deadline cutting the request
        // off, which says nothing of the store. Taken for nothing having
        // come, the next wait's first read finds out at once.
        if !(out_of_time && error.no_answer()) {
            self.failing = Some(error.to_string());
        }
        if out_of_time {
            return Err(self.ended(collecting, args));
        }
        if !self.said {
            self.said = true;
            let until = if collecting {
                " until it prints what it has"
            } else if deadline.is_some() {
                " until the timeout"
            } else {
                ""
            };
            ctx::warn(format_args!(
                "{error}; the wait goes on, trying again{until}"
            ));
        }
        let (first, most) = OFFLINE_PAUSE;
        self.pause = (self.pause * 2).clamp(first, most);
        let mut pause = self.pause;
        if let Some(after) = error.retry_after() {
            pause = pause.max(after);
        }
        if let Some(left) = left {
            pause = pause.min(left);
        }
        if let Some(held) = held {
            pause = pause.min(held);
        }
        thread::sleep(pause);
        Ok(())
    }
}

/// Whether `error`, from a worker's listening write, is about that worker or
/// the doing line given with it, which the store refused: the wait's other
/// workers may still be recorded. Any other failure is the store's own, and
/// would meet them too.
fn about_the_worker(error: &Failure) -> bool {
    use cases_store_remote::Error as RemoteError;
    use cases_store_sqlite::Error as DbError;
    let remote =
        |error: &RemoteError| matches!(error, RemoteError::Invalid(_) | RemoteError::NotListening);
    match error {
        Failure::Local(error) => matches!(
            error,
            DbError::Unnamed | DbError::Doing(_) | DbError::NotListening { .. }
        ),
        Failure::Forward { error, .. } => remote(error),
        #[cfg(feature = "remote")]
        Failure::Remote { error, .. } => remote(error),
        Failure::Named(_) => false,
    }
}

/// Whether a wait with `args` listens for messages: it picks up and names a
/// worker, and neither `--id` nor a `--kind` that leaves out messages scopes
/// it to other cases.
fn listens(args: &Args) -> bool {
    args.pickup
        && !args.filter.workers.is_empty()
        && args.ids.is_empty()
        && (args.filter.kinds.is_empty() || args.filter.kinds.contains(&Kind::Message))
}

/// A wait that listens for messages (AG-16): the id it records itself by,
/// made at its first record, the workers it records as listening, the
/// labels and kinds it waits on, the name it picks messages up as, the doing
/// line it gives on each worker's first record and on its first after a
/// lapse, the workers whose live record has had it, and when its next
/// heartbeat is due.
#[derive(Debug)]
struct Listening<'a> {
    id: Option<String>,
    workers: &'a [String],
    labels: &'a [String],
    kinds: Vec<String>,
    by: &'a str,
    /// Makes the id it records itself by: [`cases_store_sqlite::new_wait`],
    /// or in a test one that fails.
    new_wait: fn() -> Result<String, cases_store_sqlite::Error>,
    doing: Option<&'a str>,
    given: HashSet<&'a str>,
    due: Option<Instant>,
    /// The messages whose pickup got no answer, and whose read back failed
    /// too: by key, the revision it was written at and why. The next read
    /// says whether they are this wait's. Those still here when it ends are
    /// named on stderr.
    unknown: RefCell<HashMap<Key, (u64, String)>>,
    /// The messages a read found still sent after an unknown pickup, which
    /// the write may yet land on: by key, as in `unknown`. A read that finds
    /// it landed, or a retake refused as stale, reads it back; those still
    /// here when it ends are named on stderr.
    retrying: RefCell<HashMap<Key, (u64, String)>>,
    /// The messages named on stderr as ones that may be picked up, as a
    /// read found them moved on past a pickup of unknown outcome: none is
    /// printed after, nor a withdraw of it.
    named: RefCell<HashSet<Key>>,
    /// What it has to say on stderr from a write under a pickup wait's
    /// locks on the far side, said once the write is over (see
    /// [`Listening::say`]).
    later: RefCell<Vec<String>>,
    /// A pickup wait's locks on the far side, which owe the messages it
    /// names on stderr as it ends no more: a signal after does not name
    /// them again.
    far: Option<&'a FarLocks>,
}

/// What came of a pickup of a message written at a revision, by the row
/// stored at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Landed {
    /// None yet: the message is still at that revision, and the pickup may
    /// land yet.
    Not,
    /// A pickup by this wait's name: the pickup itself, or another wait's
    /// by the same name, as no read can tell them apart.
    ByName,
    /// Any other row: it came first, and the pickup can land no more.
    Other,
}

impl Drop for Listening<'_> {
    fn drop(&mut self) {
        self.say();
        // Held while it names them, so that a signal names each once: here,
        // or at the signal, as owed still. The signal lets go of the locks
        // before it takes this.
        let mut owed = self.far.map(FarLocks::owed);
        let (unknown, retrying) = (self.unknown.borrow(), self.retrying.borrow());
        for (key, (_, why)) in unknown.iter().chain(retrying.iter()) {
            warn_unsettled(*key, why);
            if let Some(owed) = &mut owed {
                owed.forget(*key);
            }
        }
    }
}

/// Names on stderr the message `key`, whose pickup got no answer, `why`.
fn warn_unsettled(key: Key, why: &str) {
    ctx::warn(unsettled(key, why));
}

/// What names the message `key`, whose pickup got no answer, `why`.
fn unsettled(key: Key, why: &str) -> String {
    format!("{key}: may be picked up, but not printed: {why}")
}

impl<'a> Listening<'a> {
    /// How a wait with `args` listens, if it does. It picks messages up as
    /// its `--by`, or its first `--worker` when `--by` is not given or is
    /// blank, as `--by "$VAR"` is when the variable is not set.
    fn of(args: &'a Args, far: Option<&'a FarLocks>) -> Option<Listening<'a>> {
        let worker = args.filter.workers.first()?;
        listens(args).then(|| Listening {
            id: None,
            workers: &args.filter.workers,
            labels: &args.filter.labels,
            kinds: args
                .filter
                .kinds
                .iter()
                .map(|kind| kind.as_str().to_owned())
                .collect(),
            by: args
                .by
                .as_deref()
                .filter(|by| !by.trim().is_empty())
                .unwrap_or(worker),
            new_wait: cases_store_sqlite::new_wait,
            doing: args.doing.as_deref(),
            given: HashSet::new(),
            due: None,
            unknown: RefCell::new(HashMap::new()),
            retrying: RefCell::new(HashMap::new()),
            named: RefCell::new(HashSet::new()),
            later: RefCell::new(Vec::new()),
            far,
        })
    }

    /// Records the wait's workers as listening, when a heartbeat is due: at
    /// the first read of a store that is there, and every [`HEARTBEAT`]
    /// after (ST-16). A store not there yet is tried again at the next read.
    /// A worker whose write fails is warned about once, the workers after it
    /// are recorded still when the failure is about that worker alone, and
    /// the next beat is a [`RETRY`] later. The record
    /// lapses when the wait stops refreshing it, whether it stops cleanly or
    /// not, so nothing is written when it ends.
    fn beat(&mut self, db: &AnyStore, warned: &mut HashSet<String>) {
        if self.due.is_some_and(|due| Instant::now() < due) {
            return;
        }
        let Some(id) = self.wait_id(warned) else {
            return;
        };
        self.forget_lapsed(db);
        let mut failed = false;
        for worker in self.workers {
            // The doing line goes on each worker's first record alone, and
            // on the first after a lapse, so that a later `cases doing` is
            // not put back, even by a beat that tries again after another
            // worker's write failed.
            let doing = self.doing.filter(|_| !self.given.contains(worker.as_str()));
            match db.listen(&id, worker, self.labels, &self.kinds, doing) {
                Ok(()) => {
                    self.given.insert(worker);
                }
                Err(error) if error.is_missing() => return,
                Err(error) => {
                    let message = format!("{worker} is not recorded as listening: {error}");
                    if warned.insert(message.clone()) {
                        ctx::warn(message);
                    }
                    failed = true;
                    // A failure of the store would meet each worker after
                    // it, a timeout each on a store that does not answer.
                    if !about_the_worker(&error) {
                        break;
                    }
                }
            }
        }
        let next = if failed { RETRY } else { HEARTBEAT };
        self.due = Some(Instant::now() + next);
    }

    /// The id the wait records itself by, made at its first beat. One that
    /// cannot be made is warned about once, in `warned`, and tried again at
    /// the next beat.
    fn wait_id(&mut self, warned: &mut HashSet<String>) -> Option<String> {
        if self.id.is_none() {
            match (self.new_wait)() {
                Ok(id) => self.id = Some(id),
                Err(error) => {
                    let message = format!("this wait is not recorded as listening: {error}");
                    if warned.insert(message.clone()) {
                        ctx::warn(message);
                    }
                }
            }
        }
        self.id.clone()
    }

    /// Forgets the doing line given to each worker none of whose waits is
    /// listening in `db`. The store keeps no doing line for such a worker,
    /// so one whose records have all lapsed, as they do when beats fail for
    /// longer than [`LAPSE`](cases_core::LAPSE), has lost the line it was
    /// given: its next record gives it again. A store that cannot be read
    /// leaves the workers as they were.
    fn forget_lapsed(&mut self, db: &AnyStore) {
        if self.doing.is_some()
            && let Ok(waits) = db.waits()
        {
            self.given
                .retain(|worker| waits.iter().any(|wait| wait.worker == *worker));
        }
    }

    /// The turn `case`, a message, gives this wait, if any: a sent message
    /// for it, which it takes, or one it took that the human has withdrawn
    /// since, while the withdraw is new (AG-04). A sent message is new to
    /// every wait whatever `--since` says, as it waits until one takes it.
    /// A take that fails is warned about once in the wait, however many
    /// reads try it again, in `warned`.
    fn message(
        &self,
        ctx: &Ctx,
        first: &First,
        since: Option<Time>,
        key: Key,
        case: &Case,
        warned: &mut HashSet<String>,
    ) -> Option<Turn> {
        match case.state() {
            State::Sent if self.is_for(case) => self.take(ctx, key, case, warned).unwrap_or(None),
            State::Withdrawn if self.took(case) => {
                let event = agent_turn(case)?;
                let fresh = !first.events.contains(&((key, case.opened_at()), event.seq))
                    || since.is_some_and(|since| event.at().is_some_and(|at| at > since));
                fresh.then(|| Turn {
                    key,
                    case: case.clone(),
                    at: event.at(),
                    fresh,
                    taken: false,
                })
            }
            _ => None,
        }
    }

    /// Whether the message `case` is sent to this wait: to one of its
    /// workers, or with one of its labels.
    fn is_for(&self, case: &Case) -> bool {
        self.workers.iter().any(|worker| worker == case.worker())
            || case
                .labels()
                .iter()
                .any(|label| self.labels.contains(label))
    }

    /// Whether this wait's session took the message `case`: its pickup is
    /// by this wait's name or one of its workers. A pickup with no `by`, as
    /// `cases pickup` without `--by` writes, is the worker's the message went
    /// to, as its actor is (AG-16).
    fn took(&self, case: &Case) -> bool {
        case.pickup()
            .is_some_and(|pickup| self.by_name(pickup, case))
    }

    /// Whether `pickup`, of the message `case`, is by this wait's name or
    /// one of its workers', as [`Listening::took`] says.
    fn by_name(&self, pickup: &Pickup, case: &Case) -> bool {
        let by = if pickup.by.trim().is_empty() {
            case.worker()
        } else {
            pickup.by.as_str()
        };
        by == self.by || self.workers.iter().any(|worker| worker == by)
    }

    /// What came of a pickup of the message `case` written at `revision`,
    /// by the row stored at it (see [`Landed`]).
    fn pickup_at(&self, revision: u64, case: &Case) -> Landed {
        let mut seqs: Vec<u64> = case
            .events()
            .iter()
            .map(|event| event.seq)
            .chain(case.problems().iter().map(|problem| problem.seq))
            .collect();
        seqs.sort_unstable();
        let Some(&seq) = usize::try_from(revision).ok().and_then(|at| seqs.get(at)) else {
            return Landed::Not;
        };
        let event = case.events().iter().find(|event| event.seq == seq);
        let by_name = event.is_some_and(|event| match &event.record {
            Record::Pickup(pickup) => self.by_name(pickup, case),
            _ => false,
        });
        if by_name {
            Landed::ByName
        } else {
            Landed::Other
        }
    }

    /// Whether `now`, a message this wait wrote a pickup for at `revision`,
    /// is picked up by that write: picked up by this wait's name, in the
    /// very next event.
    fn own_pickup(&self, revision: u64, now: &Case) -> bool {
        now.state() == State::PickedUp && now.revision() == revision + 1 && self.took(now)
    }

    /// Says on stderr what it held back while a write was under a pickup
    /// wait's locks on the far side: a stderr nobody reads would otherwise
    /// keep a signal from letting go of them.
    fn say(&self) {
        for message in self.later.take() {
            ctx::warn(message);
        }
    }

    /// Whether an earlier pickup of the message `key`, of unknown outcome,
    /// may land yet: a read found it still sent, and no take has settled it
    /// since.
    fn is_retrying(&self, key: Key) -> bool {
        self.retrying.borrow().contains_key(&key)
    }

    /// Whether an earlier pickup of the message `key` that a read found the
    /// message still sent after is settled as not this wait's, as `case`
    /// is: another row came first, and it can land no more. One that a
    /// pickup by this wait's name followed is left to be named as one that
    /// may be picked up, whatever came after it.
    fn moved_on(&self, key: Key, case: &Case) -> bool {
        let revision = self
            .retrying
            .borrow()
            .get(&key)
            .map(|&(revision, _)| revision);
        revision.is_some_and(|revision| self.pickup_at(revision, case) == Landed::Other)
    }

    /// Whether the outcome of this wait's pickup of the message `key` is
    /// still unknown.
    fn is_unknown(&self, key: Key) -> bool {
        self.unknown.borrow().contains_key(&key)
    }

    /// Settles the unknown pickup of the message `key` by `case`, as a read
    /// found it: the turn of the message when the pickup was stored, or
    /// none, the message being as any other, when it is still sent. One
    /// that has moved on past the pickup cannot say, and is to be named on
    /// stderr: that is held for [`Listening::say`], which the caller calls
    /// once it has no write under the far side's locks on its way. A pickup
    /// a read found still sent may land later: one that finds the message
    /// moved on settles it as not this wait's (see
    /// [`Listening::moved_on`]).
    fn recovered(&self, key: Key, case: &Case) -> Option<Turn> {
        let unknown = self.unknown.borrow_mut().remove(&key);
        if let Some((revision, why)) = unknown {
            if !self.own_pickup(revision, case) {
                // Still at the revision it was written at, it may land
                // yet. Still sent past it, it can land no more, and the
                // message is as any other: so an edit settles it, and a
                // later pickup by this wait's name is not taken for it.
                if self.pickup_at(revision, case) == Landed::Not {
                    self.retrying.borrow_mut().insert(key, (revision, why));
                } else if case.state() != State::Sent {
                    self.later.borrow_mut().push(unsettled(key, &why));
                    self.named.borrow_mut().insert(key);
                }
                return None;
            }
        } else {
            if !self.moved_on(key, case) {
                return None;
            }
            self.retrying.borrow_mut().remove(&key);
            return None;
        }
        Some(Turn {
            key,
            case: case.clone(),
            // The event before the pickup, as for a take that was answered.
            at: case.events().iter().rev().nth(1).and_then(Event::at),
            fresh: true,
            taken: true,
        })
    }

    /// Why a pickup's outcome is unknown, when one is.
    fn unsettled_failure(&self) -> Option<Error> {
        let unknown = self.unknown.borrow();
        let (_, why) = unknown.values().next()?;
        Some(Error::new(why.clone()))
    }

    /// Whether a pickup's outcome is still unknown, for a read to settle.
    fn unsettled(&self) -> bool {
        !self.unknown.borrow().is_empty()
    }

    /// Takes the sent message `case`: picks it up at the revision wait read
    /// it at, as this wait's name, and gives the turn of the message as it
    /// is after, or `None` when another session took it first or the human
    /// edited or withdrew it since the read. Only a failure of another sort
    /// is to be said on stderr, and once in the wait, in `warned`: a store
    /// that cannot be written would otherwise say it at every read. That is
    /// held for [`Listening::say`], which the caller calls once it has no
    /// write under the far side's locks on its way. An edited message is
    /// taken at its new revision on the next read.
    ///
    /// # Errors
    ///
    /// That failure of another sort, the message still being sent, as far
    /// as a read of it after the failure can say.
    fn take(
        &self,
        ctx: &Ctx,
        key: Key,
        case: &Case,
        warned: &mut HashSet<String>,
    ) -> Result<Option<Turn>, Error> {
        let at = case.events().last().and_then(Event::at);
        let mut pickup = Pickup::default();
        self.by.clone_into(&mut pickup.by);
        let writer = Writer::new(Some(self.by));
        let record = Record::Pickup(pickup);
        let revision = Some(case.revision());
        let taken = write::append(ctx, key, Author::Agent, &record, &writer, revision);
        thread::sleep(WRITE_PAUSE);
        // Taken, an earlier pickup of it that may land yet is settled.
        let turn = |now: Case| {
            self.retrying.borrow_mut().remove(&key);
            Turn {
                key,
                case: now,
                at,
                fresh: true,
                taken: true,
            }
        };
        match taken {
            Ok(after) => Ok(Some(turn(after))),
            Err(error) if matches!(error.status(), Status::Stale | Status::Transition) => {
                // Refused, perhaps because the earlier pickup, of unknown
                // outcome, landed after a read found the message still
                // sent: just that is taken; one by this wait's name with
                // more after it is left to be named, as a read leaves it
                // (see [`Listening::moved_on`]).
                if self.is_retrying(key) {
                    match ctx.case(key) {
                        Ok(now) if self.own_pickup(case.revision(), &now) => {
                            return Ok(Some(turn(now)));
                        }
                        Ok(now) if !self.moved_on(key, &now) => {}
                        // Another row came first, an edit included: the
                        // earlier pickup can land no more.
                        Ok(_) => {
                            self.retrying.borrow_mut().remove(&key);
                        }
                        Err(_) => {
                            self.retrying.borrow_mut().remove(&key);
                            let unknown = (case.revision(), error.to_string());
                            self.unknown.borrow_mut().insert(key, unknown);
                        }
                    }
                }
                Ok(None)
            }
            Err(error) => {
                // A pickup stored whose answer was lost is this wait's, and
                // no later wait takes the message again.
                match ctx.case(key) {
                    Ok(now) if self.own_pickup(case.revision(), &now) => {
                        return Ok(Some(turn(now)));
                    }
                    // It may land yet, even when a read back says sent.
                    // An earlier pickup that may land yet was written at
                    // this revision too, or at one before it, which it can
                    // land on no more: either lands as the read settles.
                    _ if error.outcome_unknown() => {
                        let unknown = (case.revision(), error.to_string());
                        self.retrying.borrow_mut().remove(&key);
                        self.unknown.borrow_mut().insert(key, unknown);
                        return Err(error);
                    }
                    _ => {}
                }
                let message = format!("{key}: not taken: {error}");
                if warned.insert(message.clone()) {
                    self.later.borrow_mut().push(message);
                }
                Err(error)
            }
        }
    }
}

/// Warns about each case that does not fold and each row a case skipped,
/// once in the wait, however many reads find it (AG-04, ST-05). A case that
/// does not fold has its rows read again, to say whether it is perhaps from
/// a newer cases, and only again when why it does not fold changes:
/// `unfolded` keeps, by key, the error last read again for and what it said.
fn warn_once(
    db: &AnyStore,
    cases: &Cases,
    warned: &mut HashSet<String>,
    unfolded: &mut HashMap<Key, (String, String)>,
) {
    for (key, case) in cases {
        let messages = match case {
            Ok(case) => case
                .problems()
                .iter()
                .map(|problem| format!("{key}: {}", output::problem(problem)))
                .collect(),
            Err(error) => {
                let text = error.to_string();
                let why = match unfolded.get(key) {
                    Some((seen, why)) if *seen == text => why.clone(),
                    _ => {
                        let why = match cases_core::Store::rows(db, key) {
                            Ok(Some(rows)) => output::unfolded(&rows, error),
                            _ => text.clone(),
                        };
                        unfolded.insert(*key, (text, why.clone()));
                        why
                    }
                };
                vec![format!("{key}: {why}")]
            }
        };
        for message in messages {
            if !warned.contains(&message) {
                ctx::warn(&message);
                warned.insert(message);
            }
        }
    }
}

/// Prints the cases in the order of the events that made them the turn.
/// Cases whose events have the same time, or none, are in the order they
/// were opened. With --pickup, each answered case is picked up just before
/// it is printed, so that a wait stopped part-way, or whose stdout has gone,
/// leaves the cases after the one it was on answered for the next wait. A
/// case picked up whose line then fails to print is named on stderr. The
/// messages a listening wait took were picked up before any line, so when
/// one line fails, each of them not printed yet is named too: no later wait
/// takes them again (AG-16). A pickup wait on a forwarded store checks its
/// locks there, `far`, before each pickup, and picks up nothing once they
/// may have been let go.
fn print(
    args: &Args,
    ctx: &mut Ctx,
    since: Option<Time>,
    mut turns: Vec<Turn>,
    far: Option<&FarLocks>,
) -> Result<(), Error> {
    turns.sort_by_key(|turn| turn.at);
    let next_since = turns.iter().filter_map(|turn| turn.at).chain(since).max();
    let mut actors = actors_to_name(args, ctx, &turns)?;
    // The messages wait took whose lines are not printed yet.
    let mut unprinted: Vec<Key> = turns
        .iter()
        .filter(|turn| turn.taken)
        .map(|turn| turn.key)
        .collect();
    let by = args.by.as_deref().unwrap_or_default();
    for mut turn in turns {
        let picked = args.pickup
            && turn.case.state() == State::Answered
            && pick_up_under(ctx, by, &mut turn, far);
        if args.full && picked {
            learn_actor(ctx, &turn, &mut actors);
        }
        if let Err((why, error)) = write_line(ctx, &turn, &actors, next_since, args.full) {
            warn_lost(picked.then_some(turn.key), unprinted, &why);
            return Err(error);
        }
        unprinted.retain(|key| *key != turn.key);
        // Only once the line is out: a signal while it is printed names
        // the case too, rather than wait on a stdout that may be full.
        settle(far, turn.key);
    }
    Ok(())
}

/// Names on stderr each case picked up whose line will not be printed now:
/// `picked`, the case whose line failed, then the messages wait took that
/// are still `unprinted`, so that no later wait is expected to take them.
fn warn_lost(picked: Option<Key>, unprinted: Vec<Key>, why: &str) {
    for key in picked.into_iter().chain(unprinted) {
        ctx::warn(format_args!("{key}: picked up, but not printed: {why}"));
    }
}

/// Owes the far side, under `writing`, for the message `key` after a take
/// of it, or a read that settles an earlier one: as picked up when the wait
/// `took` it; as one that may be when the pickup's outcome is unknown, or
/// an earlier pickup of it may land yet; and for nothing otherwise.
fn owe(writing: Option<&Writing>, listening: &Listening, key: Key, took: bool) {
    let Some(writing) = writing else { return };
    if took {
        writing.owe(key);
    } else if listening.is_unknown(key) || listening.is_retrying(key) {
        writing.owe_unsure(key);
    } else {
        writing.forget(key);
    }
}

/// Marks the case `key` as no longer owed to the far side, `far`, once its
/// line is out.
fn settle(far: Option<&FarLocks>, key: Key) {
    if let Some(mut owed) = far.map(FarLocks::owed) {
        owed.forget(key);
    }
}

/// The actors a wait's lines are named from. Only a whole case names its
/// actors, so a short line needs none. Read before any pickup, so that a
/// store that cannot give them fails wait before it writes. A message wait
/// took is picked up already, so it is printed with its actors named by id
/// alone rather than lost: such a wait warns and goes on, while one that
/// took nothing fails.
fn actors_to_name(args: &Args, ctx: &Ctx, turns: &[Turn]) -> Result<Known, Error> {
    let read = if args.full {
        actors_of(ctx)
    } else {
        Ok(Known::default())
    };
    match read {
        Ok(actors) => Ok(actors),
        Err(error) if turns.iter().any(|turn| turn.taken) => {
            warn_unnamed(&error);
            Ok(Known {
                unreadable: true,
                ..Known::default()
            })
        }
        Err(error) => Err(error),
    }
}

/// Picks up the answered case of `turn`, as [`pick_up`] does, unless the
/// wait's locks on the far side, `far`, may have been let go: then it picks
/// up nothing, and the case is printed as read, as one whose pickup failed
/// is. A case picked up is owed to the far side until its line is out. Says
/// whether it picked the case up.
fn pick_up_under(ctx: &Ctx, by: &str, turn: &mut Turn, far: Option<&FarLocks>) -> bool {
    match far.map(FarLocks::write).transpose() {
        Err(error) => {
            ctx::warn(format_args!("{}: not picked up: {error}", turn.key));
            false
        }
        Ok(writing) => {
            let picked = pick_up(ctx, by, turn);
            if picked.is_ok()
                && let Some(writing) = &writing
            {
                writing.owe(turn.key);
            }
            // Said with no write under the locks on its way, so that a
            // stderr nobody reads does not keep a signal from letting go.
            drop(writing);
            match picked {
                Ok(()) => true,
                Err(error) => {
                    ctx::warn(format_args!("{}: not picked up: {error}", turn.key));
                    false
                }
            }
        }
    }
}

/// Reads the table of actors again after a pickup whose actor it does not
/// have. A pickup makes its actor when the table does not have it, such as
/// for a case opened by hand, so the table is read again then, and only
/// then: the pickup's actor is the case's agent, its worker or a message's
/// taker, whom the table has after the first pickup by it. A read that fails
/// keeps the table read before, so that the case is still printed, says so
/// once, and is not tried again.
fn learn_actor(ctx: &Ctx, turn: &Turn, actors: &mut Known) {
    if actors.unreadable || actors.has(turn.case.events().last().and_then(Event::actor)) {
        return;
    }
    match actors_of(ctx) {
        Ok(now) => *actors = now,
        Err(error) => {
            warn_unnamed(&error);
            actors.unreadable = true;
        }
    }
}

/// Says on stderr that the actors could not be read, for a wait that prints
/// its cases all the same.
fn warn_unnamed(error: &Error) {
    ctx::warn(format_args!(
        "the actors cannot be read, so they are named by id: {error}"
    ));
}

/// Writes the line of `turn` to stdout. On failure, gives why, as the
/// warnings about cases picked up but not printed say it, with the error.
fn write_line(
    ctx: &mut Ctx,
    turn: &Turn,
    actors: &Known,
    next_since: Option<Time>,
    full: bool,
) -> Result<(), (String, Error)> {
    match line(turn, &actors.actors, next_since, full) {
        Ok(text) => {
            writeln!(ctx.out, "{text}").map_err(|error| (error.to_string(), Error::from(error)))
        }
        Err(error) => Err((error.to_string(), error)),
    }
}

/// The store's table of actors, as a `--full` wait names them from, with
/// the ids it has.
#[derive(Debug, Default)]
struct Known {
    actors: Actors,
    ids: HashSet<String>,
    /// Whether a read of the table failed and has been said.
    unreadable: bool,
}

impl Known {
    /// Whether the table has `actor`; an event with none needs nothing.
    fn has(&self, actor: Option<&Actor>) -> bool {
        actor.is_none_or(|actor| self.ids.contains(&actor.id))
    }
}

/// The store's actors, as [`Ctx::actors`] gives them: none from a store
/// that is not there yet.
fn actors_of(ctx: &Ctx) -> Result<Known, Error> {
    let rows = match ctx.store.actors() {
        Ok(rows) => rows,
        Err(error) if error.is_missing() => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    let ids = rows.iter().map(|row| row.id.clone()).collect();
    Ok(Known {
        actors: Actors::new(rows),
        ids,
        unreadable: false,
    })
}

/// The line `turn` prints as: its case short, or when `full` as `show
/// --json` gives it, with its actors named from `actors`, then `fresh` and
/// `next_since`.
fn line(
    turn: &Turn,
    actors: &Actors,
    next_since: Option<Time>,
    full: bool,
) -> Result<String, Error> {
    let case = if full {
        Shown::Full(Box::new(CaseJson::new(turn.key, &turn.case, actors)?))
    } else {
        Shown::Short(Box::new(Short::new(turn.key, &turn.case)))
    };
    let line = Line {
        case,
        fresh: turn.fresh,
        next_since,
    };
    // A record stored by hand or by another tool can hold line breaks,
    // which its JSON as stored keeps. Outside a string they are only white
    // space, so they become spaces. NEL and the line and paragraph
    // separators, which some readers also end a line at, can only be in a
    // string, where they are escaped. So each case is one line.
    Ok(serde_json::to_string(&line)?
        .replace(['\n', '\r'], " ")
        .replace('\u{85}', "\\u0085")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029"))
}

/// Picks up the answered case of `turn`, as the case's worker, at the
/// revision wait read it at, so that wait never picks up an answer other
/// than the one it read (AG-05, AG-12).
///
/// # Errors
///
/// Why it was not picked up, because another event landed first or for any
/// other reason: the case is left as read.
fn pick_up(ctx: &Ctx, by: &str, turn: &mut Turn) -> Result<(), Error> {
    let mut pickup = Pickup::default();
    by.clone_into(&mut pickup.by);
    let writer = write::agent_of(&turn.case);
    let record = Record::Pickup(pickup);
    let revision = Some(turn.case.revision());
    let picked = write::append(ctx, turn.key, Author::Agent, &record, &writer, revision)
        .map(|case| turn.case = case);
    thread::sleep(WRITE_PAUSE);
    picked
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use cases_store_sqlite::Db;

    use super::*;

    #[test]
    fn a_new_event_starts_the_quiet_time_again_up_to_the_cap() {
        let linger = Mood::Steady.linger().unwrap();
        let (quiet, cap) = linger;
        let start = Instant::now();
        let mut collecting = Collecting::new(start);
        let one = ((Key::new(1).unwrap(), None), 1);
        let two = ((Key::new(2).unwrap(), None), 1);
        collecting.saw([one], start);
        assert_eq!(collecting.until(linger), start + quiet);

        // An event seen before does not start it again; a new one does.
        let later = start + quiet / 2;
        collecting.saw([one], later);
        assert_eq!(collecting.until(linger), start + quiet);
        collecting.saw([one, two], later);
        assert_eq!(collecting.until(linger), later + quiet);

        // However many come, it prints by the cap.
        let late = start + cap.saturating_sub(Duration::from_secs(1));
        collecting.saw([((Key::new(3).unwrap(), None), 1)], late);
        assert_eq!(collecting.until(linger), start + cap);
    }

    /// A wait with nothing given, as `cases wait --timeout 1s` parses.
    fn timed_args() -> Args {
        args_of(&["wait", "--timeout", "1s"])
    }

    /// The `cases wait` arguments `line` parses to.
    fn args_of(line: &[&str]) -> Args {
        #[derive(clap::Parser)]
        struct Wait {
            #[command(flatten)]
            args: Args,
        }
        <Wait as clap::Parser>::parse_from(line).args
    }

    /// A message sent to the worker `w9`, at revision 1.
    fn message_to_w9() -> Case {
        let mut open = cases_core::Open::default();
        open.kind = "message".into();
        open.urgency = "today".into();
        open.title = "Rebase".into();
        open.worker = "w9".into();
        let open = cases_core::Append::new(Author::Human, &Record::Open(open));
        Case::open(&open, Time::from_unix(1_790_000_000, 0).unwrap(), None)
            .unwrap()
            .0
    }

    /// Writes `record` as `author`.
    fn write(case: &mut Case, author: Author, record: &Record) {
        let append = cases_core::Append::new(author, record);
        case.append(
            &append,
            Time::from_unix(1_790_000_100, 0).unwrap(),
            None,
            None,
        )
        .unwrap();
    }

    /// A pickup of a message by `by`.
    fn pickup_by(by: &str) -> Record {
        let mut pickup = Pickup::default();
        pickup.by = by.into();
        Record::Pickup(pickup)
    }

    #[test]
    fn only_the_wait_s_own_next_write_counts_as_its_pickup() {
        let args = args_of(&["wait", "--pickup", "--worker", "w9", "--by", "w9"]);
        let listening = Listening::of(&args, None).unwrap();
        let mut mine = message_to_w9();
        write(&mut mine, Author::Agent, &pickup_by("w9"));
        assert_eq!(mine.revision(), 2);
        assert!(listening.own_pickup(1, &mine));
        // Not the next write after the one it made.
        assert!(!listening.own_pickup(0, &mine));
        // Picked up by another name.
        let mut theirs = message_to_w9();
        write(&mut theirs, Author::Agent, &pickup_by("w8"));
        assert!(!listening.own_pickup(1, &theirs));
        // Its next write, but a withdraw, not its pickup.
        let mut withdrawn = mine.clone();
        write(
            &mut withdrawn,
            Author::Human,
            &Record::Withdraw(Withdraw::default()),
        );
        assert_eq!(withdrawn.revision(), 3);
        assert!(listening.took(&withdrawn), "{withdrawn:?}");
        assert!(!listening.own_pickup(2, &withdrawn));
    }

    #[test]
    fn a_read_settles_an_unknown_pickup() {
        let args = args_of(&["wait", "--pickup", "--worker", "w9", "--by", "w9"]);
        let listening = Listening::of(&args, None).unwrap();
        let key = Key::new(7).unwrap();
        let unknown = |revision: u64| {
            let why = String::new();
            listening.unknown.borrow_mut().insert(key, (revision, why));
        };
        // Still sent at the revision it wrote at: not stored.
        unknown(1);
        assert!(listening.recovered(key, &message_to_w9()).is_none());
        assert!(!listening.is_unknown(key));
        // Picked up by it: its own, taken.
        unknown(1);
        let mut mine = message_to_w9();
        write(&mut mine, Author::Agent, &pickup_by("w9"));
        let turn = listening.recovered(key, &mine).unwrap();
        assert!(turn.taken && turn.fresh && turn.key == key);
        assert!(!listening.is_unknown(key));
        // Still sent, and then picked up by its name: neither taken nor
        // settled, as another wait by the same name may have taken it.
        unknown(1);
        assert!(listening.recovered(key, &message_to_w9()).is_none());
        assert!(listening.is_retrying(key));
        assert!(listening.recovered(key, &message_to_w9()).is_none());
        assert!(listening.is_retrying(key));
        assert!(!listening.moved_on(key, &mine));
        assert!(listening.recovered(key, &mine).is_none());
        assert!(listening.is_retrying(key));
        assert!(listening.later.borrow().is_empty());
        // Then withdrawn: still by its name, and still left.
        let mut withdrawn = mine.clone();
        write(
            &mut withdrawn,
            Author::Human,
            &Record::Withdraw(Withdraw::default()),
        );
        assert!(!listening.moved_on(key, &withdrawn));
        listening.retrying.borrow_mut().clear();
        // Its pickup unknown, and found withdrawn after a pickup by its
        // name: named, once.
        unknown(1);
        assert!(listening.recovered(key, &withdrawn).is_none());
        assert_eq!(listening.later.take().len(), 1);
        assert!(listening.named.borrow().contains(&key));
        // Still sent, and then taken by another: settled, not its own.
        unknown(1);
        assert!(listening.recovered(key, &message_to_w9()).is_none());
        let mut theirs = message_to_w9();
        write(&mut theirs, Author::Agent, &pickup_by("w8"));
        assert!(listening.recovered(key, &theirs).is_none());
        assert!(!listening.is_retrying(key));
        assert!(listening.later.borrow().is_empty());
    }

    /// The arguments of a wait that listens as the worker `w9`.
    fn as_w9() -> Args {
        args_of(&["wait", "--pickup", "--worker", "w9", "--by", "w9"])
    }

    /// A pickup counts as this wait's session's by its `--by` or by any of
    /// its workers, and by no other name.
    #[test]
    fn a_pickup_by_the_wait_s_name_or_its_worker_s_is_its_session_s() {
        let args = args_of(&["wait", "--pickup", "--worker", "w9", "--by", "lead"]);
        let listening = Listening::of(&args, None).unwrap();
        for (by, its_own) in [("lead", true), ("w9", true), ("", true), ("w8", false)] {
            let mut case = message_to_w9();
            write(&mut case, Author::Agent, &pickup_by(by));
            assert_eq!(listening.took(&case), its_own, "{by:?}");
        }
        // A pickup by no name is the session's of the worker the message
        // went to, and not another's that shares a label with it.
        let args = args_of(&["wait", "--pickup", "--worker", "w8", "--by", "w8"]);
        let other = Listening::of(&args, None).unwrap();
        let mut case = message_to_w9();
        write(&mut case, Author::Agent, &pickup_by(""));
        assert!(!other.took(&case));
    }

    /// A withdraw of a message this wait's session took is told once: not
    /// again to a wait whose `--since` is past it.
    #[test]
    fn a_withdraw_before_since_is_not_told_again() {
        with_steady(|asked| {
            let args = as_w9();
            let listening = Listening::of(&args, None).unwrap();
            let key = Key::new(1).unwrap();
            let mut case = message_to_w9();
            write(&mut case, Author::Agent, &pickup_by("w9"));
            let withdraw = Record::Withdraw(Withdraw::default());
            write(&mut case, Author::Human, &withdraw);
            // There at the wait's first read, so only `--since` can make it
            // new.
            let mut first = First::default();
            let id = (key, case.opened_at());
            first.events = case.events().iter().map(|event| (id, event.seq)).collect();
            let told = |since: i64| {
                let since = Some(at(since));
                listening
                    .message(asked.ctx, &first, since, key, &case, &mut HashSet::new())
                    .is_some()
            };
            assert!(told(1_790_000_099));
            assert!(!told(1_790_000_100));
            assert!(!told(1_790_000_101));
        });
    }

    /// A message an agent has picked up is not the human's turn, though its
    /// last event is the agent's.
    #[test]
    fn a_message_picked_up_is_not_the_human_s_turn() {
        let mut case = message_to_w9();
        write(&mut case, Author::Agent, &pickup_by("w9"));
        assert!(human_turn(&case).is_none());
    }

    /// The message of [`message_to_w9`] in the store `db`, made with it: its
    /// key, and the case as sent.
    fn sent_to_w9(db: &AnyStore) -> (Key, Case) {
        let open = cases_core::Append::new(Author::Human, &message_to_w9().events()[0].record);
        db.create(&open, &Writer::new(Some("Ryan"))).unwrap()
    }

    /// Stores `record` on the case `key` in `db`, by `author` as `name`.
    fn store(db: &AnyStore, key: Key, author: Author, name: &str, record: &Record) {
        let append = cases_core::Append::new(author, record);
        db.append(&key, &append, &Writer::new(Some(name)), None)
            .unwrap();
    }

    /// A take refused because the message moved on, when an earlier pickup
    /// of it had no answer, reads what came first: that pickup is given as
    /// taken, so that the message is printed; another session's is not; and
    /// one by this wait's name with more after it is left to be named as the
    /// wait ends (AG-16).
    #[test]
    fn a_take_refused_after_an_unknown_pickup_says_whose_the_message_is() {
        let args = as_w9();
        // Takes the message as it was read, sent, once `came` is stored.
        let retake = |came: &[(Author, &str, Record)]| {
            let listening = Listening::of(&args, None).unwrap();
            let mut turn = None;
            let mut may_land = false;
            with_steady(|asked| {
                let (key, sent) = sent_to_w9(&asked.ctx.store);
                let unknown = (sent.revision(), "no answer".to_owned());
                listening.retrying.borrow_mut().insert(key, unknown);
                for (author, name, record) in came {
                    store(&asked.ctx.store, key, *author, name, record);
                }
                let taken = listening.take(asked.ctx, key, &sent, &mut HashSet::new());
                turn = taken.unwrap();
                may_land = listening.is_retrying(key);
                assert!(!listening.is_unknown(key));
            });
            listening.retrying.borrow_mut().clear();
            (turn, may_land)
        };
        let withdraw = || Record::Withdraw(Withdraw::default());

        let (turn, may_land) = retake(&[(Author::Agent, "w9", pickup_by("w9"))]);
        let turn = turn.unwrap();
        assert!(turn.taken && turn.fresh);
        assert_eq!(turn.case.state(), State::PickedUp);
        assert!(!may_land);

        let (turn, may_land) = retake(&[(Author::Agent, "w8", pickup_by("w8"))]);
        assert!(turn.is_none() && !may_land);

        let (turn, may_land) = retake(&[
            (Author::Agent, "w9", pickup_by("w9")),
            (Author::Human, "Ryan", withdraw()),
        ]);
        assert!(turn.is_none() && may_land);
    }

    /// A take the store fails is a failure, and not a message another
    /// session took: a wait that can take nothing by its timeout then ends
    /// with why.
    #[test]
    fn a_take_the_store_fails_is_a_failure() {
        with_steady(|asked| {
            let args = as_w9();
            let listening = Listening::of(&args, None).unwrap();
            let key = Key::new(1).unwrap();
            let taken = listening.take(asked.ctx, key, &message_to_w9(), &mut HashSet::new());
            assert_eq!(taken.map(|_| ()).unwrap_err().status(), Status::Failure);
            assert!(!listening.is_unknown(key));
        });
    }

    /// At its timeout a wait ends with exit 2, which says that nothing came,
    /// unless a pickup had no answer and no read has come since: the message
    /// may be picked up, so it ends with that failure, exit 1.
    #[test]
    fn a_timeout_with_a_pickup_of_unknown_outcome_is_that_failure() {
        with_steady(|asked| {
            let args = as_w9();
            let listening = Listening::of(&args, None).unwrap();
            let late = Asked {
                deadline: Some(Instant::now()),
                ..*asked
            };
            let end = || {
                let timeout = timed_out(&args);
                late.give_up(
                    timeout,
                    Vec::new(),
                    &[],
                    Some(&listening),
                    &mut HashSet::new(),
                )
                .map(|_| ())
                .unwrap_err()
            };
            assert_eq!(end().status(), Status::Timeout);
            let unknown = (1, "no answer".to_owned());
            let key = Key::new(1).unwrap();
            listening.unknown.borrow_mut().insert(key, unknown);
            let error = end();
            assert_eq!(error.status(), Status::Failure);
            assert_eq!(error.to_string(), "no answer");
            listening.unknown.borrow_mut().clear();
        });
    }

    /// A wait that is collecting keeps the messages its last read found, to
    /// take should the store fail before it prints. When a read finds
    /// nothing any more, it has nothing and collects no longer.
    #[test]
    fn a_collecting_wait_keeps_what_its_last_read_found() {
        let key = Key::new(1).unwrap();
        let case = message_to_w9();
        let mut gathered = Gathered {
            collecting: Some(Collecting::new(Instant::now())),
            ..Gathered::default()
        };
        gathered.note(true, holding(vec![(key, &case)]));
        assert!(gathered.collecting.is_some());
        let held: Vec<Key> = gathered.held.iter().map(|(key, _)| *key).collect();
        assert_eq!(held, [key]);

        gathered.note(false, holding(Vec::new()));
        assert!(gathered.collecting.is_none() && gathered.held.is_empty());
    }

    /// A failure of a forwarded store.
    fn forwarded(error: cases_store_remote::Error) -> Failure {
        Failure::Forward {
            error,
            forward: "ssh://devbox".into(),
        }
    }

    /// A forwarded store that gave no answer.
    fn no_answer() -> Failure {
        forwarded(cases_store_remote::Error::Transport {
            server: "ssh://devbox".into(),
            reason: "ssh failed (exit 255)".into(),
        })
    }

    /// A forwarded store that answered, to say it is limiting requests.
    fn limited() -> Failure {
        forwarded(cases_store_remote::Error::Rate { retry_after: None })
    }

    #[test]
    fn a_deadline_after_a_failed_try_is_that_failure_unless_it_collected() {
        let args = timed_args();
        let past = Some(Instant::now());
        let mut offline = Offline::default();
        let failure = limited();
        let error = offline.pause(&failure, past, false, &args, None);
        let error = error.unwrap_err();
        assert_eq!(error.status(), Status::Failure);
        assert_eq!(error.to_string(), failure.to_string());
        // With something collected, the timeout gives it.
        let error = offline.pause(&failure, past, true, &args, None);
        assert_eq!(error.unwrap_err().status(), Status::Timeout);
        // A store that answered since is back: nothing came.
        offline.reached();
        assert_eq!(offline.ended(false, &args).status(), Status::Timeout);
    }

    #[test]
    fn no_answer_at_the_deadline_is_a_failure_only_if_a_try_before_it_failed() {
        let args = timed_args();
        let past = Some(Instant::now());
        let failure = no_answer();
        // Alone it may be the deadline cutting the request off.
        let mut offline = Offline::default();
        let error = offline.pause(&failure, past, false, &args, None);
        assert_eq!(error.unwrap_err().status(), Status::Timeout);
        // After a try that failed in good time, it is that failure.
        let soon = Some(Instant::now() + Duration::from_millis(200));
        offline.pause(&failure, soon, false, &args, None).unwrap();
        let error = offline.pause(&failure, past, false, &args, None);
        let error = error.unwrap_err();
        assert_eq!(error.status(), Status::Failure);
        assert_eq!(error.to_string(), failure.to_string());
    }

    #[test]
    fn a_wait_collecting_stops_at_its_linger_or_its_deadline_whichever_is_first() {
        let start = Instant::now();
        let mut collecting = Collecting::new(start);
        collecting.saw([((Key::new(1).unwrap(), None), 1)], start);
        let end = collecting.until(Mood::Steady.linger().unwrap());
        let (soon, late) = (
            start + Duration::from_secs(1),
            start + Duration::from_secs(3600),
        );
        // Before it collects, only the deadline stops it.
        assert_eq!(until(None, Mood::Steady, None), None);
        assert_eq!(until(Some(late), Mood::Steady, None), Some(late));
        // Once it does, its linger stops it too.
        assert_eq!(until(None, Mood::Steady, Some(&collecting)), Some(end));
        assert_eq!(
            until(Some(late), Mood::Steady, Some(&collecting)),
            Some(end)
        );
        assert_eq!(
            until(Some(soon), Mood::Steady, Some(&collecting)),
            Some(soon)
        );
        // An eager wait never lingers.
        assert_eq!(
            until(Some(late), Mood::Eager, Some(&collecting)),
            Some(late)
        );
    }

    /// What a read found with nothing in it but the messages `pending`.
    fn holding(pending: Vec<(Key, &Case)>) -> Found<'_> {
        Found {
            turns: Vec::new(),
            withdrawn: Vec::new(),
            pending,
            open: true,
        }
    }

    /// Gives `check` a steady wait with no timeout, on a store not there.
    fn with_steady(check: impl FnOnce(&Asked)) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cases.db");
        let ctx = Ctx {
            store: AnyStore::Local(Db::new(&path)),
            target: crate::store::Target::Local { path },
            config: crate::config::Config::default(),
            store_flag: None,
            out: std::io::stdout().lock(),
        };
        let args = args_of(&["wait", "--mood", "steady"]);
        check(&Asked {
            args: &args,
            ctx: &ctx,
            ids: &[],
            since: None,
            mood: Mood::Steady,
            far: None,
            deadline: None,
        });
    }

    /// A message a read found stored after its pickup's answer was lost is
    /// the wait's already, so a steady wait that has just begun to collect
    /// gives it at once, rather than at the end of a new quiet time.
    #[test]
    fn a_message_already_taken_ends_a_steady_wait_at_once() {
        with_steady(|asked| {
            let nothing = holding(Vec::new());
            let mut collecting = None;
            assert!(!asked.done(&mut collecting, &nothing, &[]));

            let mut case = message_to_w9();
            write(&mut case, Author::Agent, &pickup_by("w9"));
            let taken = Turn {
                key: Key::new(1).unwrap(),
                case,
                at: None,
                fresh: true,
                taken: true,
            };
            let mut collecting = None;
            assert!(asked.done(&mut collecting, &nothing, &[taken]));
        });
    }

    /// A message held for the print is an event like any other to the quiet
    /// time: a new one starts it again, and one seen before does not.
    #[test]
    fn a_held_message_starts_the_quiet_time_again_once() {
        with_steady(|asked| {
            let start = Instant::now().checked_sub(Duration::from_secs(5)).unwrap();
            let mut collecting = Some(Collecting::new(start));
            let case = message_to_w9();
            let found = holding(vec![(Key::new(1).unwrap(), &case)]);

            assert!(!asked.done(&mut collecting, &found, &[]));
            let last = collecting.as_ref().unwrap().last;
            assert!(last > start, "{last:?} {start:?}");

            assert!(!asked.done(&mut collecting, &found, &[]));
            assert_eq!(collecting.as_ref().unwrap().last, last);
        });
    }

    #[test]
    fn eager_never_lingers_and_patient_lingers_longest() {
        assert_eq!(Mood::Eager.linger(), None);
        let (steady, patient) = (Mood::Steady.linger(), Mood::Patient.linger());
        assert!(steady.unwrap().0 < patient.unwrap().0);
        assert!(steady.unwrap().1 < patient.unwrap().1);
        assert_eq!(mood("steady").unwrap(), Mood::Steady);
        assert!(mood("Steady").is_err());
        assert!(mood("sleepy").is_err());
    }

    /// A local store at `path` whose clock reads `clock`, in seconds since
    /// the epoch, so that a test sees which beats wrote.
    fn clocked(path: &std::path::Path, clock: &Arc<AtomicI64>) -> AnyStore {
        let clock = Arc::clone(clock);
        let db = Db::new(path)
            .with_clock(move || Time::from_unix(clock.load(Ordering::SeqCst), 0).unwrap());
        AnyStore::Local(db)
    }

    /// Makes the store `db` by opening a case in it.
    fn make(db: &AnyStore) {
        let open = cases_core::Append {
            author: "agent".into(),
            event: "open".into(),
            data: r#"{"kind": "fyi", "urgency": "today", "title": "T"}"#.into(),
        };
        db.create(&open, &Writer::new(None)).unwrap();
    }

    fn listening<'a>(
        workers: &'a [String],
        labels: &'a [String],
        doing: Option<&'a str>,
    ) -> Listening<'a> {
        Listening {
            id: None,
            workers,
            labels,
            kinds: vec!["message".into()],
            by: &workers[0],
            new_wait: cases_store_sqlite::new_wait,
            doing,
            given: HashSet::new(),
            due: None,
            unknown: RefCell::default(),
            retrying: RefCell::default(),
            named: RefCell::default(),
            later: RefCell::default(),
            far: None,
        }
    }

    /// The time `secs` seconds after the epoch.
    fn at(secs: i64) -> Time {
        Time::from_unix(secs, 0).unwrap()
    }

    /// (worker, wait id, heard) of each wait recorded in `db`.
    fn heard(db: &AnyStore) -> Vec<(String, String, Time)> {
        let mut waits: Vec<_> = db
            .waits()
            .unwrap()
            .into_iter()
            .map(|wait| (wait.worker, wait.id, wait.heard))
            .collect();
        waits.sort();
        waits
    }

    /// The doing line of `worker` in `db`.
    fn doing_of(db: &AnyStore, worker: &str) -> Option<String> {
        let AnyStore::Local(local) = db else {
            unreachable!()
        };
        let listeners = local.listeners().unwrap();
        let listening = listeners.iter().find(|l| l.worker == worker).unwrap();
        listening.doing.clone()
    }

    /// The first beat records each worker, with its labels, kinds and doing
    /// line, under one wait id. Until the heartbeat is due no beat writes;
    /// once it is, the beat refreshes each record under the same id, and
    /// does not put back a doing line cleared since (ST-16, AG-17).
    #[test]
    fn a_listening_wait_records_its_workers_again_only_once_a_heartbeat_is_due() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicI64::new(100));
        let db = clocked(&dir.path().join("cases.db"), &clock);
        make(&db);
        let workers = ["ada".to_owned(), "bo".to_owned()];
        let labels = ["ops".to_owned()];
        let mut listening = listening(&workers, &labels, Some("reading"));
        let mut warned = HashSet::new();

        listening.beat(&db, &mut warned);
        let id = listening.id.clone().expect("the first beat makes an id");
        let ada = ("ada".to_owned(), id.clone());
        let bo = ("bo".to_owned(), id.clone());
        assert_eq!(
            heard(&db),
            [
                (ada.0.clone(), ada.1.clone(), at(100)),
                (bo.0.clone(), bo.1.clone(), at(100))
            ]
        );
        let waits = db.waits().unwrap();
        assert!(waits.iter().all(|wait| wait.labels == labels));
        assert!(waits.iter().all(|wait| wait.kinds == ["message"]));
        assert_eq!(doing_of(&db, "ada").as_deref(), Some("reading"));
        assert_eq!(doing_of(&db, "bo").as_deref(), Some("reading"));
        let due = listening.due.expect("a beat that wrote sets the next");
        assert!(due > Instant::now() + HEARTBEAT / 2, "{due:?}");
        assert!(warned.is_empty(), "{warned:?}");

        // `cases doing` clears the line; a beat before the heartbeat is due
        // writes nothing.
        let AnyStore::Local(local) = &db else {
            unreachable!()
        };
        local.set_doing("ada", "").unwrap();
        clock.store(105, Ordering::SeqCst);
        listening.beat(&db, &mut warned);
        assert_eq!(listening.due, Some(due));
        assert!(heard(&db).iter().all(|(.., heard)| *heard == at(100)));

        // Once it is due, the beat refreshes both, and the line stays clear.
        listening.due = Some(Instant::now());
        clock.store(110, Ordering::SeqCst);
        listening.beat(&db, &mut warned);
        assert_eq!(heard(&db), [(ada.0, ada.1, at(110)), (bo.0, bo.1, at(110))]);
        assert_eq!(listening.id.as_deref(), Some(id.as_str()));
        assert_eq!(doing_of(&db, "ada"), None);
        assert!(listening.due.unwrap() > Instant::now() + HEARTBEAT / 2);
        assert!(warned.is_empty(), "{warned:?}");
    }

    /// A beat on a store not there yet makes nothing and warns of nothing,
    /// and the next beat tries again: once the store is there, it records
    /// the wait under the id the first beat made (ST-08).
    #[test]
    fn a_wait_on_a_store_not_there_yet_records_itself_once_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cases.db");
        let clock = Arc::new(AtomicI64::new(100));
        let db = clocked(&path, &clock);
        let workers = ["ada".to_owned()];
        let mut listening = listening(&workers, &[], Some("reading"));
        let mut warned = HashSet::new();

        listening.beat(&db, &mut warned);
        assert!(!path.exists());
        assert!(warned.is_empty(), "{warned:?}");
        assert_eq!(listening.due, None);
        let id = listening
            .id
            .clone()
            .expect("the id is made before the write");

        make(&db);
        listening.beat(&db, &mut warned);
        assert_eq!(heard(&db), [("ada".to_owned(), id, at(100))]);
        assert_eq!(doing_of(&db, "ada").as_deref(), Some("reading"));
        assert!(listening.due.is_some());
        assert!(warned.is_empty(), "{warned:?}");
    }

    /// A write that fails for the store, not for one worker, such as a file
    /// that is not a store, ends the beat at the first worker: one write and
    /// one warning, however many workers the wait has, rather than one each.
    /// The beat tries them all again a [`RETRY`] later.
    #[test]
    fn a_store_that_fails_is_written_once_a_beat_whatever_the_workers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cases.db");
        std::fs::write(&path, "not a database, but a file of text").unwrap();
        let clock = Arc::new(AtomicI64::new(100));
        let db = clocked(&path, &clock);
        let workers = ["ada".to_owned(), "bo".to_owned(), "cy".to_owned()];
        let mut listening = listening(&workers, &[], Some("reading"));
        let mut warned = HashSet::new();

        listening.beat(&db, &mut warned);
        assert_eq!(warned.len(), 1, "{warned:?}");
        let warning = warned.iter().next().unwrap().clone();
        assert!(
            warning.starts_with("ada is not recorded as listening: "),
            "{warning}"
        );
        let due = listening.due.expect("a beat that failed sets the next");
        assert!(due > Instant::now() + RETRY / 2, "{due:?}");

        listening.due = Some(Instant::now());
        listening.beat(&db, &mut warned);
        assert_eq!(warned, HashSet::from([warning]));
    }

    /// A worker whose write fails is warned about once, however many beats
    /// meet it, and the workers after it are still recorded. The beat that
    /// met it tries again a [`RETRY`] later, not at the next read; a doing
    /// line that went on a worker's record, and was cleared since, is not
    /// put back by it (AG-17). A blank worker stands in for a failing
    /// write: `--pickup` refuses one, and the store refuses to record it.
    #[test]
    fn a_worker_whose_write_fails_is_warned_about_once_and_the_rest_are_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicI64::new(100));
        let db = clocked(&dir.path().join("cases.db"), &clock);
        make(&db);
        let workers = ["ada".to_owned(), " ".to_owned(), "bo".to_owned()];
        let mut listening = listening(&workers, &[], Some("reading"));
        let mut warned = HashSet::new();

        listening.beat(&db, &mut warned);
        assert_eq!(warned.len(), 1, "{warned:?}");
        let warning = warned.iter().next().unwrap().clone();
        assert!(
            warning.starts_with("  is not recorded as listening: "),
            "{warning}"
        );
        let id = listening.id.clone().unwrap();
        let recorded = |secs| {
            [
                ("ada".to_owned(), id.clone(), at(secs)),
                ("bo".to_owned(), id.clone(), at(secs)),
            ]
        };
        assert_eq!(heard(&db), recorded(100));
        assert_eq!(doing_of(&db, "ada").as_deref(), Some("reading"));
        assert_eq!(doing_of(&db, "bo").as_deref(), Some("reading"));
        let due = listening.due.expect("a beat that failed sets the next");
        assert!(due > Instant::now() + RETRY / 2, "{due:?}");

        // Until the retry is due, no beat writes.
        clock.store(105, Ordering::SeqCst);
        listening.beat(&db, &mut warned);
        assert_eq!(listening.due, Some(due));
        assert_eq!(heard(&db), recorded(100));

        // Once it is, the beat writes each worker again, warns no more, and
        // leaves the lines `cases doing` cleared as they are.
        let AnyStore::Local(local) = &db else {
            unreachable!()
        };
        local.set_doing("ada", "").unwrap();
        local.set_doing("bo", "").unwrap();
        listening.due = Some(Instant::now());
        clock.store(110, Ordering::SeqCst);
        listening.beat(&db, &mut warned);
        assert_eq!(warned, HashSet::from([warning]));
        assert_eq!(heard(&db), recorded(110));
        assert_eq!(doing_of(&db, "ada"), None);
        assert_eq!(doing_of(&db, "bo"), None);
        assert!(listening.due.unwrap() > Instant::now() + RETRY / 2);
    }

    /// A wait that cannot make the id it records itself by is not recorded,
    /// says so once however many beats meet it, and tries again at the next
    /// beat: a beat that makes it records the wait (ST-16).
    #[test]
    fn a_wait_that_cannot_make_its_id_says_so_once_and_tries_again() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicI64::new(100));
        let db = clocked(&dir.path().join("cases.db"), &clock);
        make(&db);
        let workers = ["ada".to_owned()];
        let mut listening = listening(&workers, &[], None);
        listening.new_wait = || {
            Err(cases_store_sqlite::Error::Io(std::io::Error::other(
                "no randomness",
            )))
        };
        let mut warned = HashSet::new();

        listening.beat(&db, &mut warned);
        listening.beat(&db, &mut warned);
        assert_eq!(
            warned.iter().collect::<Vec<_>>(),
            ["this wait is not recorded as listening: no randomness"]
        );
        assert!(listening.id.is_none());
        assert!(listening.due.is_none(), "{:?}", listening.due);
        assert!(heard(&db).is_empty());

        listening.new_wait = cases_store_sqlite::new_wait;
        listening.beat(&db, &mut warned);
        let id = listening.id.clone().expect("the beat made an id");
        assert_eq!(heard(&db), [("ada".to_owned(), id, at(100))]);
    }

    /// A record that lapses takes the worker's doing line with it, as the
    /// store keeps no line for a worker none of whose waits is listening.
    /// Once a beat writes again, after beats that failed for longer than a
    /// record lives, the record it makes has the line again, while a line
    /// cleared before the lapse stays cleared on a record that lived.
    #[test]
    fn a_record_that_lapsed_while_beats_failed_gets_its_doing_line_again() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicI64::new(100));
        let db = clocked(&dir.path().join("cases.db"), &clock);
        make(&db);
        let gone = dir.path().join("gone");
        std::fs::write(&gone, "not a database, but a file of text").unwrap();
        let unreachable = clocked(&gone, &clock);
        let workers = ["ada".to_owned()];
        let mut listening = listening(&workers, &[], Some("reading"));
        let mut warned = HashSet::new();

        listening.beat(&db, &mut warned);
        assert_eq!(doing_of(&db, "ada").as_deref(), Some("reading"));

        // Every beat fails for longer than a record lives.
        let lapse = i64::try_from(cases_core::LAPSE.as_secs()).unwrap();
        for secs in [115, 130, 145] {
            clock.store(secs, Ordering::SeqCst);
            listening.due = Some(Instant::now());
            listening.beat(&unreachable, &mut warned);
        }
        assert_eq!(warned.len(), 1, "{warned:?}");
        clock.store(100 + lapse + 1, Ordering::SeqCst);
        assert!(db.waits().unwrap().is_empty(), "the record has lapsed");

        // The next beat that succeeds gives the line again.
        listening.due = Some(Instant::now());
        listening.beat(&db, &mut warned);
        assert_eq!(heard(&db).len(), 1);
        assert_eq!(doing_of(&db, "ada").as_deref(), Some("reading"));

        // A line cleared while that record lives stays cleared.
        let AnyStore::Local(local) = &db else {
            unreachable!()
        };
        local.set_doing("ada", "").unwrap();
        clock.store(100 + lapse + 16, Ordering::SeqCst);
        listening.due = Some(Instant::now());
        listening.beat(&db, &mut warned);
        assert_eq!(doing_of(&db, "ada"), None);
    }

    /// A `--full` wait names actors from the store's table: none from a
    /// store not there, as one removed while the wait runs is, and every
    /// actor the table has, by id, from one that is.
    #[test]
    fn the_actors_of_a_store_not_there_are_none_and_of_one_there_are_its_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cases.db");
        let ctx = |db| Ctx {
            store: db,
            target: crate::store::Target::Local { path: path.clone() },
            config: crate::config::Config::default(),
            store_flag: None,
            out: std::io::stdout().lock(),
        };
        let clock = Arc::new(AtomicI64::new(100));
        let none = actors_of(&ctx(clocked(&path, &clock))).unwrap();
        assert!(none.ids.is_empty());
        assert!(!path.exists());

        let db = clocked(&path, &clock);
        make(&db);
        let known = actors_of(&ctx(db)).unwrap();
        let actor = |id: &str| {
            let mut actor = Actor::default();
            id.clone_into(&mut actor.id);
            actor
        };
        assert_eq!(known.ids.len(), 1);
        let agent = actor(known.ids.iter().next().unwrap());
        assert!(known.has(Some(&agent)));
        assert!(known.has(None));
        assert!(!known.has(Some(&actor("gone"))));
    }
}
