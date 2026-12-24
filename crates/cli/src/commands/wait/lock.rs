//! The locks a pickup wait holds on what it picks up (AG-05). A pickup wait
//! writes the pickup itself, after which the case is no longer the agent's
//! turn, so a second pickup wait on the same worker, label or id would wait
//! for ever on an answer the first took. Each pickup wait on a local store
//! takes a lock for each worker, label or id it names (wait says which), and
//! one that finds any of them held refuses to start.
//!
//! The locks are the operating system's advisory file locks, on files in a
//! directory beside the store: `<store file>-waits/`, one file to a worker,
//! label or id. The system lets go of them when the process ends, however
//! it ends, so a wait started after the last one exited always starts.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read as _, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process;

use cases_core::Time;

use crate::error::Error;
use crate::instance::{self, fnv1a};
use crate::output;

/// The locks one pickup wait holds, until it is dropped.
#[derive(Debug)]
pub(crate) struct Held {
    files: Vec<File>,
}

/// Empties each file before its lock is let go, so that a file names its
/// holder only while it is held: a refusal between the next take and its
/// line then names no process that has ended, or one that has its pid
/// since. A wait that dies without this, such as by a signal, leaves its
/// line until the next take writes its own.
impl Drop for Held {
    fn drop(&mut self) {
        for file in &self.files {
            let _ = file.set_len(0);
        }
    }
}

/// What a lock is on: a label, a worker or an id, and its text.
pub(crate) type Scope = (&'static str, String);

/// What a lock is on, by its name: `label`, `worker` or `id`.
pub(crate) fn what(name: &str) -> Option<&'static str> {
    ["label", "worker", "id"].into_iter().find(|w| *w == name)
}

/// Why the locks were not taken.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// Another process holds one of them, as the error says.
    Held(Error),
    /// The directory or a file of the locks could not be made or locked.
    Failed(Error),
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Error {
        match refusal {
            Refusal::Held(error) | Refusal::Failed(error) => error,
        }
    }
}

/// Takes the lock on each of `scopes` for the store at `store`, by whatever
/// path names it: the locks are beside the store file itself.
///
/// # Errors
///
/// When another process holds one of them, naming that one and, when its
/// file says so, the process and when it started; or when the directory or
/// a file cannot be made.
pub(crate) fn take(store: &Path, scopes: &[Scope]) -> Result<Held, Refusal> {
    let dir = dir(store)
        .map_err(|error| Refusal::Failed(Error::new(format!("{}: {error}", store.display()))))?;
    fs::create_dir_all(&dir)
        .map_err(|error| Refusal::Failed(Error::new(format!("{}: {error}", dir.display()))))?;
    let started = output::now().map_err(Refusal::Failed)?;
    // Once each, as a second open of a file this process has locked is
    // refused like another's, and in one order, so that two waits on the
    // same scopes cannot each take one and refuse each other.
    let mut scopes = scopes.to_vec();
    scopes.sort();
    scopes.dedup();
    // Held as each is taken, so that a refusal empties and lets go of those
    // taken before it.
    let mut held = Held { files: Vec::new() };
    for (what, text) in &scopes {
        let path = dir.join(name(what, text));
        let failed = |error: std::io::Error| {
            Refusal::Failed(Error::new(format!("{}: {error}", path.display())))
        };
        // Not truncated: the file says who holds the lock until it is taken.
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(failed)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let holder = holder(&mut file);
                return Err(Refusal::Held(Error::new(format!(
                    "another wait is already picking up {what} {text:?}{holder}; read its \
                     output instead of starting a second"
                ))));
            }
            Err(TryLockError::Error(error)) => return Err(failed(error)),
        }
        let said = file
            .set_len(0)
            .and_then(|()| file.seek(SeekFrom::Start(0)))
            .and_then(|_| say_holder(&mut file, process::id(), &started));
        // Held before a failure to say so is given, so that it is emptied
        // as it is let go.
        held.files.push(file);
        said.map_err(failed)?;
    }
    Ok(held)
}

/// Writes who holds a lock, the process `pid` since `started`, to its
/// `file`, built first and written in one write, where a formatted write
/// would make a write of each piece: a second wait that reads the file as it
/// is written then finds it empty or whole, as file systems mostly give a
/// short write. Where one does not, [`holder`] takes only a whole line.
fn say_holder(file: &mut impl Write, pid: u32, started: &Time) -> std::io::Result<()> {
    file.write_all(format!("{pid} {started}\n").as_bytes())
}

/// The directory of the locks for the store at `store`: beside it, named
/// after it, as SQLite names its `-wal` and `-shm` files. The path is
/// resolved first ([`instance::resolve`]), so that a symlink to the store
/// file, by which a second wait would otherwise lock beside the link, finds
/// the same directory as the store's own path. A path with no symlink in it
/// gives the directory it always gave.
fn dir(store: &Path) -> std::io::Result<PathBuf> {
    let store = instance::resolve(&std::path::absolute(store)?);
    let mut name = store.file_name().unwrap_or_default().to_owned();
    name.push("-waits");
    Ok(store.with_file_name(name))
}

/// The file of the lock on `what` `text`: a slug of the text for people,
/// and a hash of it, since labels and workers are free text that a slug
/// leaves out of, or two can share.
fn name(what: &str, text: &str) -> String {
    let slug = output::slug(text);
    format!("{what}-{slug}-{:016x}", fnv1a(text.as_bytes()))
}

/// Who holds the lock on `file`, as its holder wrote it: ` (pid <pid>, since
/// <time>)`, or nothing when the file does not say, such as just after the
/// lock was taken, or says it by half: only a whole line, ending in a
/// newline, names the holder.
fn holder(file: &mut File) -> String {
    let mut text = String::new();
    if file.read_to_string(&mut text).is_err() {
        return String::new();
    }
    let Some(line) = text.strip_suffix('\n') else {
        return String::new();
    };
    match line.trim().split_once(' ') {
        Some((pid, since)) if pid.parse::<u32>().is_ok() && !since.is_empty() => {
            format!(" (pid {pid}, since {since})")
        }
        _ => String::new(),
    }
}

/// [`take`], for a test that has just let go of the locks in this process:
/// a lock is refused for a moment longer while a child that another test's
/// thread is starting has the lock's file open, from its fork until its
/// exec, so a refusal is tried again for up to 2 s. Only the tests start
/// children in a process that holds locks: `cases wait` and `cases
/// dial-stdio` start none.
#[cfg(test)]
pub(crate) fn take_freed(store: &Path, scopes: &[Scope]) -> Result<Held, Refusal> {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match take(store, scopes) {
            Err(Refusal::Held(_)) if std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            taken => return taken,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_is_beside_the_store() {
        assert_eq!(
            dir(Path::new("/data/cases.db")).unwrap(),
            Path::new("/data/cases.db-waits")
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_directory_is_beside_the_store_file_by_any_path_to_it() {
        let temp = tempfile::tempdir().unwrap();
        let real = fs::canonicalize(temp.path()).unwrap();
        let store = real.join("cases.db");
        let want = real.join("cases.db-waits");
        // Not there yet: nothing is made, and the path is taken as it is.
        assert_eq!(dir(&store).unwrap(), want);
        assert!(fs::read_dir(&real).unwrap().next().is_none());
        fs::write(&store, "").unwrap();
        std::os::unix::fs::symlink(&store, real.join("link.db")).unwrap();
        assert_eq!(dir(&real.join("link.db")).unwrap(), want);
        assert_eq!(dir(&store).unwrap(), want);
        // A lock taken by one path is held against the other.
        let _held = take(&real.join("link.db"), &[("worker", "w".into())]).unwrap();
        assert!(matches!(
            take(&store, &[("worker", "w".into())]),
            Err(Refusal::Held(_))
        ));
    }

    #[test]
    fn names_tell_apart_what_a_slug_does_not() {
        assert_ne!(name("label", "Deploy"), name("label", "deploy"));
        assert_ne!(name("label", "a/b"), name("label", "a b"));
        assert_ne!(name("label", "x"), name("worker", "x"));
        assert!(name("label", "../../etc").starts_with("label-etc-"));
    }

    #[test]
    fn what_a_lock_is_on_is_one_of_three() {
        for name in ["label", "worker", "id"] {
            assert_eq!(what(name), Some(name));
        }
        for name in ["", "Label", "../x", "kind"] {
            assert_eq!(what(name), None, "{name:?}");
        }
    }

    #[test]
    fn a_lock_that_cannot_be_made_is_a_failure_not_a_holder() {
        let dir = tempfile::tempdir().unwrap();
        // The directory of the locks is where a file is.
        let store = dir.path().join("cases.db");
        fs::write(dir.path().join("cases.db-waits"), "").unwrap();
        assert!(matches!(
            take(&store, &[("label", "deploy".into())]),
            Err(Refusal::Failed(_))
        ));
    }

    #[test]
    fn a_scope_named_twice_is_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("cases.db");
        let deploy = ("label", "deploy".to_owned());
        drop(take(&store, &[deploy.clone(), deploy]).unwrap());
    }

    /// What a file is written with, a write at a time.
    #[derive(Default)]
    struct Writes(Vec<Vec<u8>>);

    impl Write for Writes {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.push(buf.to_vec());
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The holder's line is written whole, in one write, so that a second
    /// wait that reads it as it is written finds it empty or whole, and
    /// never names the holder by half.
    #[test]
    fn the_holder_s_line_is_written_in_one_write() {
        let mut writes = Writes::default();
        let started = Time::from_unix(1_700_000_000, 0).unwrap();
        say_holder(&mut writes, 4321, &started).unwrap();
        assert_eq!(writes.0, [format!("4321 {started}\n").into_bytes()]);
    }

    /// The file of a lock taken holds one whole line, the holder's pid and
    /// when it started.
    #[test]
    fn a_lock_s_file_holds_its_holder_s_whole_line() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("cases.db");
        let _held = take(&store, &[("label", "deploy".into())]).unwrap();
        let file = super::dir(&store).unwrap().join(name("label", "deploy"));
        let text = fs::read_to_string(file).unwrap();
        let (pid, started) = text.strip_suffix('\n').unwrap().split_once(' ').unwrap();
        assert_eq!(pid, process::id().to_string(), "{text:?}");
        assert!(
            !started.is_empty() && !started.contains(char::is_whitespace),
            "{text:?}"
        );
    }

    /// A lock let go says no holder, so that a refusal between the next
    /// take and its line names no process that has ended, or a process
    /// that has its pid since. So does each lock a take that was refused
    /// had taken before the refusal.
    #[test]
    fn a_lock_let_go_names_no_holder() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("cases.db");
        let locks = super::dir(&store).unwrap();
        drop(take(&store, &[("label", "deploy".into())]).unwrap());
        assert_eq!(
            fs::read_to_string(locks.join(name("label", "deploy"))).unwrap(),
            ""
        );
        let held = take_freed(&store, &[("label", "deploy".into())]).unwrap();
        // The id's lock comes first, as the scopes are taken in order, and
        // is taken before the refusal.
        assert!(matches!(
            take(&store, &[("label", "deploy".into()), ("id", "x".into())]),
            Err(Refusal::Held(_))
        ));
        assert_eq!(fs::read_to_string(locks.join(name("id", "x"))).unwrap(), "");
        drop(held);
    }

    /// Only a whole line names the holder: a line cut short, as a read
    /// could find one being written, names none.
    #[test]
    fn only_a_whole_line_names_the_holder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let named = |text: &str| {
            fs::write(&path, text).unwrap();
            holder(&mut File::open(&path).unwrap())
        };
        assert_eq!(
            named("42 2026-01-02T03:04:05Z\n"),
            " (pid 42, since 2026-01-02T03:04:05Z)"
        );
        assert_eq!(named("42 2026-01-02T03:04:05Z"), "");
        assert_eq!(named("42 2026-01-02"), "");
        assert_eq!(named("42"), "");
        assert_eq!(named(""), "");
    }

    #[test]
    fn a_second_take_is_refused_naming_the_holder() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("cases.db");
        let held = take(&store, &[("label", "deploy".into())]).unwrap();
        let Err(Refusal::Held(error)) = take(
            &store,
            &[("worker", "w".into()), ("label", "deploy".into())],
        ) else {
            panic!("the second take was not refused as held");
        };
        let message = error.to_string();
        assert!(
            message.starts_with(&format!(
                "another wait is already picking up label \"deploy\" (pid {}, since ",
                process::id()
            )),
            "{message}"
        );
        // The worker's lock, taken before the refusal, is let go.
        drop(take_freed(&store, &[("worker", "w".into())]).unwrap());
        drop(held);
        drop(take_freed(&store, &[("label", "deploy".into())]).unwrap());
    }
}
