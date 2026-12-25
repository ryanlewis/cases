//! The pipe a forwarded store is reached by: HTTP/1.1 over a child
//! process's stdin and stdout, such as `ssh host cases dial-stdio`, or a
//! command of the user's that ends in it on the far side.
//!
//! The HTTP client opens one child for each connection it makes, and keeps
//! it while it is idle, as it would keep a socket: a later request reuses
//! it, and a connection that fails is dropped and the next request starts a
//! new child. A child's stdout is read, and its stdin written, on threads
//! of their own, so a read or a write can time out as a socket's does: a
//! request larger than the pipe holds, to a child that does not read it,
//! would otherwise wait for as long as the child lasts. Its stderr is
//! kept, the last part of it, to say why a child ended with no answer.
//!
//! A [`Hold`](crate::Hold) is a child of its own, outside the HTTP client,
//! sent one request and kept open after its answer, for what the far side
//! holds for as long as the connection lasts.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport,
};

/// The most of a child's stderr that is kept, from its end.
const STDERR_KEPT: usize = 4096;

/// How long a child that closed its stdout is given to exit, so that its
/// status and stderr can say why.
const EXIT_GRACE: Duration = Duration::from_secs(2);

/// How long the end of a child's stderr is waited for once it has exited,
/// so that what it wrote just before is kept. Short, since something the
/// child started can hold its stderr open for much longer.
const STDERR_GRACE: Duration = Duration::from_millis(200);

/// How long a child is given to exit after its stdin is closed, when its
/// connection is dropped with no write stuck, before it is killed.
const CLOSE_GRACE: Duration = Duration::from_millis(200);

/// The most an answer's head may hold, with the blank line that ends it,
/// read by [`Pipe::exchange`].
const ANSWER_HEAD_LIMIT: usize = 64 * 1024;

/// How a forwarded store is dialled: the program to run, its arguments and
/// any environment to add, and the name it goes by in an error, such as
/// `ssh://devbox`. The program speaks the store routes over its stdin and
/// stdout, as `cases dial-stdio` does.
///
/// ```
/// use cases_store_remote::Dial;
///
/// let dial = Dial::new("ssh", "ssh://devbox").args(["devbox", "cases", "dial-stdio"]);
/// assert_eq!(dial.to_string(), "ssh://devbox");
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dial {
    program: OsString,
    args: Vec<OsString>,
    envs: Vec<(OsString, OsString)>,
    name: String,
}

impl Dial {
    /// A dial that runs `program`, named `name` in errors.
    #[must_use]
    pub fn new(program: impl Into<OsString>, name: impl Into<String>) -> Dial {
        Dial {
            program: program.into(),
            args: Vec::new(),
            envs: Vec::new(),
            name: name.into(),
        }
    }

    /// The dial, with `args` after those it has.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Dial
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// The dial, with `key` set to `value` in the child's environment.
    #[must_use]
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Dial {
        self.envs.push((key.into(), value.into()));
        self
    }

    /// The program it runs.
    #[must_use]
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// The arguments it runs the program with.
    #[must_use]
    pub fn arguments(&self) -> &[OsString] {
        &self.args
    }

    /// Whether it is over ssh, named `ssh://...`, whose exit code 255 is
    /// ssh's own failure.
    fn over_ssh(&self) -> bool {
        self.name.starts_with("ssh://")
    }

    /// Starts the child, with its stdin, stdout and stderr piped, in a
    /// process group of its own, so that a Ctrl-C at the terminal stops
    /// this process alone: its children end as their stdin does, once a
    /// request on its way has its answer, and a pickup wait lets go of its
    /// locks over its hold's connection rather than lose it to the signal.
    fn spawn(&self) -> io::Result<Child> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        for (key, value) in &self.envs {
            command.env(key, value);
        }
        command.spawn()
    }
}

impl fmt::Display for Dial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// The connector that makes each connection a new child.
#[derive(Debug)]
pub(crate) struct PipeConnector {
    dial: Arc<Dial>,
}

impl PipeConnector {
    pub(crate) fn new(dial: Dial) -> PipeConnector {
        PipeConnector {
            dial: Arc::new(dial),
        }
    }
}

impl Connector<()> for PipeConnector {
    type Out = Pipe;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _chained: Option<()>,
    ) -> Result<Option<Pipe>, ureq::Error> {
        let config = details.config;
        Pipe::start(
            &self.dial,
            config.input_buffer_size(),
            config.output_buffer_size(),
        )
        .map(Some)
    }
}

/// A resolver that looks nothing up: a pipe has no address.
#[derive(Debug)]
pub(crate) struct NoAddress;

impl Resolver for NoAddress {
    fn resolve(
        &self,
        _uri: &Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addrs = self.empty();
        addrs.truncate(0);
        addrs.push(SocketAddr::from(([127, 0, 0, 1], 0)));
        Ok(addrs)
    }
}

/// What the stdout thread sends: bytes, or the error that ended it. Its
/// end, with the sender dropped, is the end of the child's stdout.
type Chunk = io::Result<Vec<u8>>;

/// A child's stdin, written on a thread of its own: each request is sent
/// to the thread, and its result sent back, so that it can be waited for
/// with a time limit. Dropped, it ends the thread once a write on its way
/// is done, which closes the stdin.
struct Stdin {
    requests: Sender<Vec<u8>>,
    /// In a mutex for the same reason as the pipe's `stdout`.
    written: Mutex<Receiver<io::Result<()>>>,
    /// Set once a write was not done in time, or its answer did not come in
    /// time ([`Pipe::refuse_more`]). The write's bytes may be in the pipe in
    /// part, or the answer may come late, so the child cannot take another
    /// request: each later write fails at once.
    stuck: bool,
}

impl Stdin {
    fn new(mut stdin: ChildStdin) -> Stdin {
        let (requests, to_write) = mpsc::channel::<Vec<u8>>();
        let (done, written) = mpsc::channel();
        thread::spawn(move || {
            // A write that fails ends the thread, and the connection: the
            // child closed its stdin, or ended. A write the child does not
            // read ends when it is killed, as its pipe is dropped.
            for bytes in to_write {
                let result = stdin.write_all(&bytes).and_then(|()| stdin.flush());
                let failed = result.is_err();
                if done.send(result).is_err() || failed {
                    return;
                }
            }
        });
        Stdin {
            requests,
            written: Mutex::new(written),
            stuck: false,
        }
    }
}

/// Where the answer to a pipe's last request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Read to its end, or there was no request.
    Done,
    /// Not read to its end: a pipe dropped so has given the request up.
    Due,
    /// Waited for no longer, but the child keeps its grace: see
    /// [`Pipe::exchange`].
    Late,
}

/// One connection: a child, its stdin, what it has written to stdout and
/// not been read yet, and its stderr.
pub(crate) struct Pipe {
    dial: Arc<Dial>,
    child: Child,
    /// Boxed, to keep the pipe as small as a stdin alone left it.
    stdin: Option<Box<Stdin>>,
    /// In a mutex only so that the pipe is `Sync`, as a transport must be:
    /// it is reached through `&mut self` alone.
    stdout: Mutex<Receiver<Chunk>>,
    /// Bytes from stdout that did not fit the input buffer.
    pending: VecDeque<u8>,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// Disconnected once the child's stderr has ended and all of it is
    /// kept. In a mutex for the same reason as `stdout`.
    stderr_ended: Mutex<Receiver<()>>,
    buffers: LazyBuffers,
    /// Set once the child's stdout ended or failed.
    ended: bool,
    /// Where the answer to the last request is.
    answer: Answer,
    /// Set once the child is reaped, where its status cannot be read
    /// without: its id may then be another's.
    reaped: bool,
}

impl fmt::Debug for Pipe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pipe")
            .field("dial", &self.dial)
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

impl Pipe {
    /// Starts a child for `dial`.
    pub(crate) fn start(
        dial: &Arc<Dial>,
        input: usize,
        output: usize,
    ) -> Result<Pipe, ureq::Error> {
        let mut child = dial.spawn().map_err(|error| {
            ureq::Error::Io(io::Error::new(
                error.kind(),
                format!("could not run {}: {error}", dial.program.to_string_lossy()),
            ))
        })?;
        let stdin = child.stdin.take().map(|stdin| Box::new(Stdin::new(stdin)));
        let mut stdout = child.stdout.take().ok_or_else(|| no_pipe("stdout"))?;
        let mut stderr = child.stderr.take().ok_or_else(|| no_pipe("stderr"))?;
        let (send, stdout_chunks) = mpsc::channel();
        thread::spawn(move || read_stdout(&mut stdout, &send));
        let kept = Arc::new(Mutex::new(Vec::new()));
        let keeping = Arc::clone(&kept);
        let (ending, stderr_ended) = mpsc::channel::<()>();
        thread::spawn(move || {
            // Dropped when the thread ends, which tells `closed` so.
            let _ending = ending;
            keep_stderr(&mut stderr, &keeping);
        });
        Ok(Pipe {
            dial: Arc::clone(dial),
            child,
            stdin,
            stdout: Mutex::new(stdout_chunks),
            pending: VecDeque::new(),
            stderr: kept,
            stderr_ended: Mutex::new(stderr_ended),
            buffers: LazyBuffers::new(input, output),
            ended: false,
            answer: Answer::Done,
            reaped: false,
        })
    }

    /// Writes `bytes` to the child's stdin, within `within` (no limit for
    /// `None`), or fails as a timeout for `reason`. A write that fails
    /// says why the child closed its stdin, when it exits.
    fn write(
        &mut self,
        bytes: Vec<u8>,
        within: Option<Duration>,
        reason: ureq::Timeout,
    ) -> Result<(), ureq::Error> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(self.closed());
        };
        if stdin.stuck {
            return Err(ureq::Error::Timeout(reason));
        }
        self.answer = Answer::Due;
        let written = if stdin.requests.send(bytes).is_ok() {
            let written = stdin
                .written
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            match within {
                Some(within) => written.recv_timeout(within),
                None => written.recv().map_err(|_| RecvTimeoutError::Disconnected),
            }
        } else {
            Err(RecvTimeoutError::Disconnected)
        };
        match written {
            Ok(Ok(())) => Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                stdin.stuck = true;
                Err(ureq::Error::Timeout(reason))
            }
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {
                self.stdin = None;
                Err(self.closed())
            }
        }
    }

    /// Makes the pipe take no other request, once a request's answer did not
    /// come in time, as a write not done in time does: the late answer would
    /// be read as the next one's. Whether its child is killed at once when
    /// it is dropped is the pipe's [`Answer`]'s to say.
    fn refuse_more(&mut self) {
        if let Some(stdin) = self.stdin.as_mut() {
            stdin.stuck = true;
        }
    }

    /// The child's status, once it has exited, waiting up to `grace`, or
    /// `None` when it has not, or cannot be read. On Linux, where its tests
    /// run, the child is left unreaped: its id is then its own until
    /// [`Pipe::kill`] reaps it, after killing its group. Elsewhere reading
    /// it reaps it, and its group is not killed after, so what it started
    /// can outlast a child that exited on its own there. Only the status's
    /// [`code`](ExitStatus::code) is read.
    fn exited(&mut self, grace: Duration) -> Option<ExitStatus> {
        const POLL: Duration = Duration::from_millis(10);
        // A number of looks, not a deadline, so that the wait ends however
        // its checks go.
        for _ in 0..grace.as_millis().div_ceil(POLL.as_millis()) {
            if let Some(status) = self.status() {
                return Some(status);
            }
            if self.reaped {
                return None;
            }
            thread::sleep(POLL);
        }
        self.status()
    }

    /// The child's status, if it has exited: read without reaping it on
    /// Linux, and reaping it elsewhere. A child whose status cannot be read,
    /// such as one something else reaped, counts as reaped, so that its id,
    /// which may now be another's, is not used again.
    fn status(&mut self) -> Option<ExitStatus> {
        #[cfg(target_os = "linux")]
        {
            use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
            use std::os::unix::process::ExitStatusExt;
            let options = WaitIdOptions::EXITED
                .union(WaitIdOptions::NOHANG)
                .union(WaitIdOptions::NOWAIT);
            let found = match waitid(WaitId::Pid(Pid::from_child(&self.child)), options) {
                Ok(found) => found?,
                Err(rustix::io::Errno::INTR) => return None,
                Err(_) => {
                    self.reaped = true;
                    return None;
                }
            };
            // As wait(2) encodes them: the code in the second byte, or the
            // signal in the first.
            let raw = match (found.exit_status(), found.terminating_signal()) {
                (Some(code), _) => code << 8,
                (None, Some(signal)) => signal,
                (None, None) => return None,
            };
            Some(ExitStatus::from_raw(raw))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let status = self.child.try_wait().ok()??;
            self.reaped = true;
            Some(status)
        }
    }

    /// Whether the child is there still, between exchanges: its stdout has
    /// not ended, nor sent anything not asked for, and it can take another
    /// request.
    pub(crate) fn is_open(&mut self) -> bool {
        if self.stdin.as_ref().is_some_and(|stdin| stdin.stuck) {
            return false;
        }
        let stdout = self
            .stdout
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        !self.ended && matches!(stdout.try_recv(), Err(TryRecvError::Empty))
    }

    /// The error for a child that closed its stdout, or its stdin, with no
    /// answer: why, from its exit status and the last line of its stderr.
    pub(crate) fn closed(&mut self) -> ureq::Error {
        let status = self.exited(EXIT_GRACE);
        // A child that has exited may have written its last line to stderr
        // just before, and not all of it be kept yet: wait a little for the
        // end of its stderr.
        if status.is_some() {
            let _ = self
                .stderr_ended
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .recv_timeout(STDERR_GRACE);
        }
        let stderr = String::from_utf8_lossy(
            &self
                .stderr
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        )
        .into_owned();
        ureq::Error::Io(why_closed(
            self.dial.over_ssh(),
            status.and_then(|s| s.code()),
            &stderr,
        ))
    }
}

impl Pipe {
    /// Sends `request`, as it is, and reads one answer, sent with its
    /// length and a body of at most `limit` bytes, within `timeout`: its
    /// status and body. The connection stays open after it. An answer that
    /// does not come in time leaves the pipe taking no other request. With
    /// `give_up`, the request is given up: the child is killed at once when
    /// the pipe is dropped, as it is for any answer not read to its end. For
    /// a local child, such as an `exec:` forward's, that keeps a write the
    /// caller was told failed from landing afterwards; over ssh the request
    /// may be on the far side already, so it may or may not have been
    /// stored. Without it, the child keeps its grace when the pipe is
    /// dropped, for a request that is better late than never if the child
    /// finishes within it, such as a hold's release.
    pub(crate) fn exchange(
        &mut self,
        request: &[u8],
        timeout: Duration,
        limit: u64,
        give_up: bool,
    ) -> Result<(u16, Vec<u8>), ureq::Error> {
        let deadline = Instant::now() + timeout;
        self.write(request.to_vec(), Some(timeout), ureq::Timeout::Global)?;
        let mut got = Vec::new();
        loop {
            if let Some(answer) = answer_in(&got, limit)? {
                self.answer = Answer::Done;
                return Ok(answer);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let stdout = self
                .stdout
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            match stdout.recv_timeout(left) {
                Ok(Ok(bytes)) => got.extend(bytes),
                Ok(Err(error)) => {
                    self.ended = true;
                    return Err(ureq::Error::Io(error));
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.refuse_more();
                    if !give_up {
                        self.answer = Answer::Late;
                    }
                    return Err(ureq::Error::Timeout(ureq::Timeout::Global));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.ended = true;
                    return Err(self.closed());
                }
            }
        }
    }
}

/// The status and body of the answer `got` begins with, once all of it is
/// there, or `None` until it is.
fn answer_in(got: &[u8], limit: u64) -> Result<Option<(u16, Vec<u8>)>, ureq::Error> {
    let bad = |why: &str| ureq::Error::Io(io::Error::new(io::ErrorKind::InvalidData, why));
    let end = got.windows(4).position(|w| w == b"\r\n\r\n");
    // The head with its blank line, or as much of it as is there: checked
    // for both, so that a head over the limit is refused however it comes.
    if end.map_or(got.len(), |end| end + 4) > ANSWER_HEAD_LIMIT {
        return Err(bad("the answer's head is over 64 KiB"));
    }
    let Some(end) = end else {
        return Ok(None);
    };
    let head =
        std::str::from_utf8(&got[..end]).map_err(|_| bad("the answer's head is not UTF-8"))?;
    let (status, length) = answer_head(head).map_err(bad)?;
    if length > limit {
        return Err(ureq::Error::BodyExceedsLimit(limit));
    }
    let start = end + 4;
    let length = usize::try_from(length).map_err(|_| ureq::Error::BodyExceedsLimit(limit))?;
    if got.len() < start + length {
        return Ok(None);
    }
    Ok(Some((status, got[start..start + length].to_vec())))
}

/// Sends what the child's `stdout` gives, chunk by chunk, until it ends or
/// nobody takes it. A read that fails, other than by being interrupted,
/// ends the connection, as its end does: the request is sent again, if it
/// may be.
fn read_stdout(stdout: &mut impl Read, send: &Sender<io::Result<Vec<u8>>>) {
    let mut buf = vec![0; 16 * 1024];
    loop {
        match stdout.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                if send.send(Ok(buf[..n].to_vec())).is_err() {
                    return;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                let _ = send.send(Err(error));
                return;
            }
        }
    }
}

/// Keeps the last [`STDERR_KEPT`] bytes the child's `stderr` gives in
/// `kept`, until it ends or a read fails other than by being interrupted.
fn keep_stderr(stderr: &mut impl Read, kept: &Mutex<Vec<u8>>) {
    let mut buf = [0; 1024];
    loop {
        let n = match stderr.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.extend_from_slice(&buf[..n]);
        let over = kept.len().saturating_sub(STDERR_KEPT);
        kept.drain(..over);
    }
}

/// The status and the body's length the answer's `head` gives, read
/// strictly: each line ended by CRLF alone, the version 1.0 or 1.1, a
/// status of three digits, each header's name a token, no transfer coding,
/// and one length, of digits alone; or why it gives none.
fn answer_head(head: &str) -> Result<(u16, u64), &'static str> {
    // A bare CR or LF would end a line for some readers and not for
    // others, so it could hide a header in the one before (RFC 9112, 2.2).
    if head.split("\r\n").any(|line| line.contains(['\r', '\n'])) {
        return Err("the answer's line has a bare CR or LF");
    }
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| {
            let mut parts = line.split(' ');
            matches!(parts.next()?, "HTTP/1.0" | "HTTP/1.1").then_some(())?;
            // Three digits (RFC 9112, 4), of a final answer: an interim
            // one (1xx) would leave the real answer to be read as the next
            // one's, and none is below 100 (RFC 9110, 15).
            let status = parts.next()?;
            (status.len() == 3 && status.bytes().all(|b| b.is_ascii_digit())).then_some(())?;
            status
                .parse::<u16>()
                .ok()
                .filter(|s| (200..=599).contains(s))
        })
        .ok_or("the answer's status line is not one")?;
    let mut length = None;
    for line in lines {
        // A name is a token (RFC 9110, 5.6.2), so not one with space
        // before it or its colon, nor a line that goes on from the last
        // (RFC 9112, 5.2).
        let Some((name, value)) = line.split_once(':').filter(|(name, _)| is_token(name)) else {
            return Err("the answer's header is not one");
        };
        // A transfer coding with a length is an error (RFC 9112, 6.3), and
        // without one the body's end is not known.
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err("the answer has a transfer coding");
        }
        if !name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        // One, of digits alone (RFC 9112, 6.3), with spaces and tabs
        // alone around it.
        let value = value.trim_matches([' ', '\t']);
        if length.is_some() || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
            return Err("the answer's length is not one");
        }
        length = Some(value.parse::<u64>().unwrap_or(u64::MAX));
    }
    Ok((status, length.ok_or("the answer has no length")?))
}

/// Whether `text` is a token (RFC 9110, 5.6.2): one or more of the
/// letters, digits and marks a header's name may hold.
fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

/// The error for a pipe the child was not given.
fn no_pipe(which: &str) -> ureq::Error {
    ureq::Error::Io(io::Error::other(format!("the child has no {which}")))
}

/// Why a child closed the connection with no answer, from its exit code
/// (`None` while it runs, or when a signal ended it) and its stderr, and
/// whether it is ssh (`over_ssh`), whose own failures exit 255. A far
/// side with no cases, or one too old for `dial-stdio`, will not do better
/// on another try: its error is of kind [`io::ErrorKind::NotFound`] or
/// [`io::ErrorKind::Unsupported`], which the client gives as
/// [`Error::Dial`](crate::Error::Dial). Any other is
/// [`io::ErrorKind::UnexpectedEof`], a connection lost.
pub(crate) fn why_closed(over_ssh: bool, code: Option<i32>, stderr: &str) -> io::Error {
    let last = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("");
    let said = if last.is_empty() {
        String::new()
    } else {
        format!(": {last}")
    };
    if stderr.contains("unrecognized subcommand") && stderr.contains("dial-stdio") {
        return io::Error::new(
            io::ErrorKind::Unsupported,
            "the cases on the far side has no dial-stdio: upgrade it there",
        );
    }
    let lost = |message: String| io::Error::new(io::ErrorKind::UnexpectedEof, message);
    match code {
        Some(127) if over_ssh => io::Error::new(
            io::ErrorKind::NotFound,
            format!("there is no cases on the far side's PATH (exit 127){said}"),
        ),
        // The shell that runs the command says which it did not find:
        // the command, or cases at the far end of it.
        Some(127) => io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "a command was not found (exit 127){said}; the command must run cases \
                 dial-stdio on the far side"
            ),
        ),
        // The dial passes BatchMode=yes, so ssh asks for nothing: a
        // password, a key's passphrase or a new host key fails it.
        Some(255)
            if over_ssh
                && (stderr.contains("Permission denied")
                    || stderr.contains("Host key verification failed")) =>
        {
            lost(format!(
                "ssh failed (exit 255){said}; cases runs ssh with BatchMode=yes, so it cannot \
                 ask for a password, a passphrase or a new host key: use a key in an ssh \
                 agent, and accept the host's key with a plain ssh to it first"
            ))
        }
        Some(255) if over_ssh => lost(format!("ssh failed (exit 255){said}")),
        Some(code) => lost(format!("the connection closed (exit {code}){said}")),
        None => lost(format!("the connection closed{said}")),
    }
}

impl Transport for Pipe {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        let timeout = timeout.for_write();
        if timeout.after.is_zero() {
            return Err(ureq::Error::Timeout(timeout.reason));
        }
        let output = self.buffers.output()[..amount].to_vec();
        self.write(
            output,
            timeout.not_zero().map(|after| *after),
            timeout.reason,
        )
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let timeout = timeout.for_read();
        if self.pending.is_empty() {
            if self.ended {
                return Err(self.closed());
            }
            if timeout.after.is_zero() {
                return Err(ureq::Error::Timeout(timeout.reason));
            }
            let stdout = self
                .stdout
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner);
            let chunk = match timeout.not_zero() {
                Some(after) => stdout.recv_timeout(*after),
                None => stdout.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match chunk {
                Ok(Ok(bytes)) => self.pending.extend(bytes),
                Ok(Err(error)) => {
                    self.ended = true;
                    return Err(ureq::Error::Io(error));
                }
                Err(RecvTimeoutError::Timeout) => {
                    // The wait for a 100 Continue ends with the body sent
                    // all the same, so it gives up nothing.
                    if timeout.reason != ureq::Timeout::Await100 {
                        self.refuse_more();
                    }
                    return Err(ureq::Error::Timeout(timeout.reason));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.ended = true;
                    return Err(self.closed());
                }
            }
        }
        let input = self.buffers.input_append_buf();
        let n = input.len().min(self.pending.len());
        for (slot, byte) in input.iter_mut().zip(self.pending.drain(..n)) {
            *slot = byte;
        }
        self.buffers.input_appended(n);
        // Progress: bytes were waiting, and the HTTP client asks for input
        // only with room in its buffer, so at least one was appended.
        Ok(true)
    }

    /// Whether the connection can take another request. A pipe that
    /// failed is never asked: the HTTP client drops it. It asks only once
    /// an answer is read to its end, before it keeps the pipe for another
    /// request, or of a pipe it kept: no answer is due after.
    fn is_open(&mut self) -> bool {
        self.answer = Answer::Done;
        // Bytes the child sent past its answer close it, as does a write
        // or an answer not done in time.
        if !self.pending.is_empty() || self.stdin.as_ref().is_none_or(|stdin| stdin.stuck) {
            return false;
        }
        // So do bytes it sent since, and its stdout's end.
        let stdout = self
            .stdout
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        match stdout.try_recv() {
            Err(TryRecvError::Empty) => {}
            Ok(_) | Err(TryRecvError::Disconnected) => {
                self.ended = true;
                return false;
            }
        }
        self.exited(Duration::ZERO).is_none()
    }
}

impl Drop for Pipe {
    /// Closes the child's stdin, which ends `cases dial-stdio`, gives the
    /// child a little time to exit, and then kills its process group, its
    /// own (it was started in one), so that what it started goes too, such
    /// as the commands of an `exec:` forward's shell that did not exec the
    /// last. On Linux the group is killed whether the child exited or not;
    /// elsewhere only if it had not, as its status cannot be read there
    /// without reaping it. The group is killed before the child is reaped,
    /// while its id cannot be another's, and the child itself too, in case
    /// it left the group.
    ///
    /// A child with a write not done in time is killed at once: the write's
    /// thread holds its stdin, so the child would not see it close, and any
    /// grace is only time in which a request given up on could still land.
    /// So is a child whose answer was not read to its end, whatever ended
    /// the wait for it, for the second reason: a local child, killed,
    /// cannot store the request after all. A patient exchange's child
    /// keeps its grace. The HTTP client says an answer was read to its end
    /// only as it asks whether it can keep the pipe for another request: a
    /// pipe it drops after an answer without asking, as it can when the
    /// answer said to close, has its child killed at once too.
    fn drop(&mut self) {
        let stuck = self.stdin.as_ref().is_some_and(|stdin| stdin.stuck);
        let at_once = match self.answer {
            Answer::Due => true,
            Answer::Late => false,
            Answer::Done => stuck,
        };
        if at_once {
            // Killed before its stdin is closed, so that it never sees the
            // close and goes on as a child that ends on its own would.
            self.kill();
            self.stdin = None;
            return;
        }
        self.stdin = None;
        // Whether it exited or not, what it started may not have.
        self.exited(CLOSE_GRACE);
        self.kill();
    }
}

impl Pipe {
    /// Kills the child and its process group, and reaps it. The group is
    /// killed only while the child is not reaped, while its id cannot be
    /// another's: on Linux its status is read first, which finds a child
    /// something else reaped.
    fn kill(&mut self) {
        #[cfg(target_os = "linux")]
        self.status();
        if !self.reaped {
            #[cfg(unix)]
            let _ = rustix::process::kill_process_group(
                rustix::process::Pid::from_child(&self.child),
                rustix::process::Signal::KILL,
            );
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod properties;

#[cfg(test)]
mod tests {
    use super::*;

    /// How long, in seconds, a child runs that is to be killed at once: far
    /// longer than that takes, and not for ever, so that one that is not
    /// killed fails its test rather than hangs it.
    #[cfg(unix)]
    const RUNS_ON: &str = "5";

    /// A reader that gives what it is told to, read by read, then its end.
    struct Script(VecDeque<io::Result<&'static [u8]>>);

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.pop_front() {
                None => Ok(0),
                Some(Ok(bytes)) => {
                    buf[..bytes.len()].copy_from_slice(bytes);
                    Ok(bytes.len())
                }
                Some(Err(error)) => Err(error),
            }
        }
    }

    fn failed(kind: io::ErrorKind) -> io::Result<&'static [u8]> {
        Err(io::Error::from(kind))
    }

    #[test]
    fn a_stdout_read_that_fails_is_sent_and_ends_the_reading() {
        let mut stdout = Script(
            [
                Ok(&b"HTTP"[..]),
                failed(io::ErrorKind::Other),
                Ok(&b"more"[..]),
            ]
            .into(),
        );
        let (send, got) = mpsc::channel();
        read_stdout(&mut stdout, &send);
        drop(send);
        let got: Vec<_> = got
            .iter()
            .map(|chunk| chunk.map_err(|e| e.kind()))
            .collect();
        assert_eq!(got, [Ok(b"HTTP".to_vec()), Err(io::ErrorKind::Other)]);
    }

    /// An interrupted read is read again, as `Read` says to: a signal to
    /// the process does not end a healthy connection.
    #[test]
    fn a_stdout_read_that_is_interrupted_is_read_again() {
        let mut stdout = Script(
            [
                Ok(&b"HTTP"[..]),
                failed(io::ErrorKind::Interrupted),
                Ok(&b"/1.1"[..]),
            ]
            .into(),
        );
        let (send, got) = mpsc::channel();
        read_stdout(&mut stdout, &send);
        drop(send);
        let got: Vec<_> = got
            .iter()
            .map(|chunk| chunk.map_err(|e| e.kind()))
            .collect();
        assert_eq!(got, [Ok(b"HTTP".to_vec()), Ok(b"/1.1".to_vec())]);
    }

    #[test]
    fn stdout_nobody_takes_is_not_read_on() {
        let mut stdout = Script([Ok(&b"HTTP"[..]), Ok(&b"more"[..])].into());
        let (send, got) = mpsc::channel();
        drop(got);
        read_stdout(&mut stdout, &send);
        assert_eq!(stdout.0.len(), 1);
    }

    #[test]
    fn only_the_last_of_stderr_is_kept() {
        let kept = Mutex::new(Vec::new());
        let mut stderr = Script(
            [
                Ok(&[b'a'; 1000][..]),
                Ok(&[b'b'; 1000][..]),
                Ok(&[b'c'; 1000][..]),
                Ok(&[b'd'; 1000][..]),
                Ok(&[b'e'; 1000][..]),
            ]
            .into(),
        );
        keep_stderr(&mut stderr, &kept);
        let kept = kept.into_inner().unwrap();
        assert_eq!(kept.len(), STDERR_KEPT);
        let mut last = vec![b'a'; STDERR_KEPT - 4000];
        for b in *b"bcde" {
            last.extend([b; 1000]);
        }
        assert_eq!(kept, last);
    }

    #[test]
    fn stderr_is_kept_past_an_interrupted_read_and_up_to_a_failed_one() {
        let kept = Mutex::new(Vec::new());
        let mut stderr = Script(
            [
                Ok(&b"no "[..]),
                failed(io::ErrorKind::Interrupted),
                Ok(&b"such host"[..]),
                failed(io::ErrorKind::Other),
                Ok(&b" and more"[..]),
            ]
            .into(),
        );
        keep_stderr(&mut stderr, &kept);
        assert_eq!(kept.into_inner().unwrap(), b"no such host");
    }

    /// A write not done in time holds the child's stdin on its thread, so
    /// the child cannot see it close: it is killed, with no grace in which
    /// it could yet read what the request's caller has given up on.
    #[cfg(unix)]
    #[test]
    fn a_stuck_pipe_s_child_is_killed_at_once() {
        let dial = Arc::new(Dial::new("sleep", "exec:sleep").args([RUNS_ON]));
        // A grace is never shorter than itself, so one drop inside it is
        // enough, and a busy machine gets three goes at one.
        let inside = (0..3).any(|_| {
            let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
            let written = pipe.write(
                vec![0; 1 << 20],
                Some(Duration::from_millis(50)),
                ureq::Timeout::Global,
            );
            assert!(
                matches!(written, Err(ureq::Error::Timeout(_))),
                "{written:?}"
            );
            let start = Instant::now();
            drop(pipe);
            start.elapsed() < CLOSE_GRACE
        });
        assert!(inside);
    }

    /// A request small enough to fit in the pipe is written at once, but
    /// an answer not read in time gives it up all the same: its child is
    /// killed at once too, with no grace in which it could yet land.
    #[cfg(unix)]
    #[test]
    fn a_pipe_whose_answer_timed_out_kills_its_child_at_once() {
        let dial = Arc::new(Dial::new("sleep", "exec:sleep").args([RUNS_ON]));
        let inside = (0..3).any(|_| {
            let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
            let exchanged = pipe.exchange(
                b"GET / HTTP/1.1\r\n\r\n",
                Duration::from_millis(50),
                10,
                true,
            );
            assert!(
                matches!(exchanged, Err(ureq::Error::Timeout(_))),
                "{exchanged:?}"
            );
            let start = Instant::now();
            drop(pipe);
            start.elapsed() < CLOSE_GRACE
        });
        assert!(inside);
    }

    /// A request written whose answer is not read to its end is given up
    /// on when the pipe is dropped, however the caller came to stop: its
    /// budget ran out with none left to wait with, as the HTTP client's
    /// own checks can end it without asking the pipe, or the read failed.
    #[cfg(unix)]
    #[test]
    fn a_pipe_dropped_with_its_answer_due_kills_its_child_at_once() {
        let dial = Arc::new(Dial::new("sleep", "exec:sleep").args([RUNS_ON]));
        let inside = (0..3).any(|_| {
            let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
            pipe.write(
                b"GET / HTTP/1.1\r\n\r\n".to_vec(),
                Some(Duration::from_secs(5)),
                ureq::Timeout::Global,
            )
            .unwrap();
            let start = Instant::now();
            drop(pipe);
            start.elapsed() < CLOSE_GRACE
        });
        assert!(inside);
    }

    /// A pipe whose answer did not come in time takes no other request, as
    /// the late answer would be read as the next one's: whether its child
    /// is given up or keeps its grace.
    #[cfg(unix)]
    #[test]
    fn a_pipe_whose_answer_timed_out_takes_no_other_request() {
        let dial = Arc::new(Dial::new("sleep", "exec:sleep").args([RUNS_ON]));
        for give_up in [true, false] {
            let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
            let request = b"GET / HTTP/1.1\r\n\r\n";
            let exchanged = pipe.exchange(request, Duration::from_millis(30), 10, give_up);
            assert!(
                matches!(exchanged, Err(ureq::Error::Timeout(_))),
                "{give_up}: {exchanged:?}"
            );
            assert!(!pipe.is_open(), "{give_up}");
            assert!(!Transport::is_open(&mut pipe), "{give_up}");
            let again = pipe.exchange(request, Duration::from_secs(5), 10, give_up);
            assert!(
                matches!(again, Err(ureq::Error::Timeout(_))),
                "{give_up}: {again:?}"
            );
        }
    }

    /// The wait for a 100 Continue that ends is no answer given up on: the
    /// HTTP client sends the body all the same, so the pipe still takes it.
    #[cfg(unix)]
    #[test]
    fn a_wait_for_100_continue_that_ends_leaves_the_pipe_taking_the_body() {
        let dial = Arc::new(Dial::new("sleep", "exec:sleep").args([RUNS_ON]));
        let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        let waited = Transport::await_input(
            &mut pipe,
            NextTimeout {
                after: Duration::from_millis(30).into(),
                reason: ureq::Timeout::Await100,
                per_read: None,
                per_write: None,
            },
        );
        assert!(
            matches!(waited, Err(ureq::Error::Timeout(ureq::Timeout::Await100))),
            "{waited:?}"
        );
        let written = pipe.write(
            b"{}".to_vec(),
            Some(Duration::from_secs(5)),
            ureq::Timeout::SendBody,
        );
        assert!(written.is_ok(), "{written:?}");
    }

    /// A child that exits on its own once its stdin closes, leaving what it
    /// started running, still has its process group killed: the group is
    /// killed before the child is reaped, whether it exited or not.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_child_started_is_killed_when_the_child_exits_on_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let dial = Arc::new(
            Dial::new("sh", "exec:sh")
                .args(["-c", "sleep 30 & echo $! > \"$PID\"; cat > /dev/null"])
                .env("PID", &pid_file),
        );
        let pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let pid = loop {
            if let Ok(pid) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = pid.trim().parse::<i32>()
            {
                break pid;
            }
            assert!(Instant::now() < until, "the child did not start");
            thread::sleep(Duration::from_millis(5));
        };
        drop(pipe);
        // Killed, it is gone, or a zombie where nothing reaps it, as in a
        // container whose first process does not.
        let running = || {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, rest)| !rest.starts_with('Z'))
            })
        };
        let until = Instant::now() + Duration::from_secs(2);
        while running() {
            assert!(Instant::now() < until, "{pid} is still running");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// A child something else reaped has no status to read: it counts as
    /// reaped at once, so that its id, which may now be another's, is not
    /// waited on through the grace, nor its group killed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_reaped_by_something_else_counts_as_reaped_at_once() {
        use rustix::process::{Pid, WaitOptions, waitpid};
        let dial = Arc::new(Dial::new("true", "exec:true"));
        let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        let pid = Pid::from_child(&pipe.child);
        waitpid(Some(pid), WaitOptions::empty()).unwrap();
        let start = Instant::now();
        assert!(pipe.exited(Duration::from_secs(5)).is_none());
        assert!(pipe.reaped);
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
    }

    /// Nor is a child something else reaped killed by its id, which may now
    /// be another's, even when nothing looked for its status first.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_reaped_by_something_else_is_not_killed_by_its_id() {
        use rustix::process::{Pid, WaitOptions, waitpid};
        let dial = Arc::new(Dial::new("true", "exec:true"));
        let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        waitpid(Some(Pid::from_child(&pipe.child)), WaitOptions::empty()).unwrap();
        pipe.kill();
        assert!(pipe.reaped);
    }

    /// What `look` gives for a pipe to a child that runs on, within 5 s:
    /// on another thread, so that a look that never ends fails the test, not
    /// hangs it.
    fn within_bound<T: Send + 'static>(look: impl FnOnce(&mut Pipe) -> T + Send + 'static) -> T {
        let dial = Arc::new(Dial::new("sleep", "exec:sleep").args(["30"]));
        let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        let (send, got) = mpsc::channel();
        thread::spawn(move || {
            let _ = send.send(look(&mut pipe));
        });
        got.recv_timeout(Duration::from_secs(5))
            .expect("it ended within 5 s")
    }

    /// A child that runs on has not exited: the look gives up at once with
    /// no grace, and with one, once it is over.
    #[test]
    fn a_child_that_runs_on_has_not_exited_once_the_grace_is_over() {
        let (now, later, reaped) = within_bound(|pipe| {
            let now = pipe.exited(Duration::ZERO);
            let start = Instant::now();
            let later = pipe
                .exited(Duration::from_millis(50))
                .map(|_| start.elapsed());
            (now, later, pipe.reaped)
        });
        assert_eq!((now, later, reaped), (None, None, false));
    }

    /// A child that runs on is killed and reaped at once.
    #[test]
    fn a_child_that_runs_on_is_killed_at_once() {
        let status = within_bound(|pipe| {
            pipe.kill();
            pipe.child.try_wait()
        });
        assert!(matches!(status, Ok(Some(_))), "{status:?}");
    }

    /// A child killed by a signal has exited, with no code.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_killed_by_a_signal_has_exited() {
        use std::os::unix::process::ExitStatusExt;
        let dial = Arc::new(Dial::new("sleep", "exec:sleep").args(["30"]));
        let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&pipe.child),
            rustix::process::Signal::KILL,
        )
        .unwrap();
        let status = pipe.exited(Duration::from_secs(5)).expect("it exited");
        assert_eq!((status.code(), status.signal()), (None, Some(9)));
        assert!(!pipe.reaped);
    }

    /// A pipe that is not stuck closes the child's stdin, and gives it its
    /// grace to end as it will. The child waits in its shell, not in a `cat`
    /// of its own, so that one process has to run in the grace and not two.
    #[cfg(unix)]
    #[test]
    fn a_pipe_not_stuck_gives_its_child_time_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let ended = dir.path().join("ended");
        let dial = Arc::new(
            Dial::new("sh", "exec:sh")
                .args(["-c", ": > \"$READY\"; read -r _; : > \"$ENDED\""])
                .env("READY", &ready)
                .env("ENDED", &ended),
        );
        let pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            assert!(Instant::now() < until, "the child did not start");
            thread::sleep(Duration::from_millis(5));
        }
        drop(pipe);
        assert!(ended.exists());
    }

    #[test]
    fn an_answer_is_read_once_all_of_it_is_there() {
        let answer = b"HTTP/1.1 409 Conflict\r\ncontent-length: 2\r\n\r\n{}";
        for n in 0..answer.len() {
            assert!(answer_in(&answer[..n], 10).unwrap().is_none(), "{n}");
        }
        assert_eq!(answer_in(answer, 10).unwrap(), Some((409, b"{}".to_vec())));
        let empty = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(answer_in(empty, 10).unwrap(), Some((200, Vec::new())));
    }

    #[test]
    fn an_answer_s_head_is_read_strictly() {
        let (status, header, length) = (
            "the answer's status line is not one",
            "the answer's header is not one",
            "the answer's length is not one",
        );
        for (bad, why) in [
            // The version is 1.0 or 1.1, as it is written.
            (&b"HTTP/1.x 200 OK\r\nContent-Length: 0\r\n\r\n"[..], status),
            (b"HTTP/1. 200 OK\r\nContent-Length: 0\r\n\r\n", status),
            (b"HTTP/1.10 200 OK\r\nContent-Length: 0\r\n\r\n", status),
            // A name is a token: not a line that goes on from the last
            // (RFC 9112, 5.2), nor one with space before it or its colon.
            // Each has a length of its own as well, so that it is refused
            // for its name and not for want of one.
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n Content-Length: 5\r\n\r\nhello",
                header,
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\tContent-Length: 5\r\n\r\nhello",
                header,
            ),
            (
                b"HTTP/1.1 200 OK\r\n X: a\r\nContent-Length: 0\r\n\r\n",
                header,
            ),
            (
                b"HTTP/1.1 200 OK\r\nX : a\r\nContent-Length: 0\r\n\r\n",
                header,
            ),
            (
                b"HTTP/1.1 200 OK\r\n:x\r\nContent-Length: 0\r\n\r\n",
                header,
            ),
            (
                b"HTTP/1.1 200 OK\r\na b: 1\r\nContent-Length: 0\r\n\r\n",
                header,
            ),
            // A line with no colon is no header.
            (
                b"HTTP/1.1 200 OK\r\njunk\r\nContent-Length: 0\r\n\r\n",
                header,
            ),
            // One length, of digits alone (RFC 9112, 6.3), with spaces and
            // tabs alone around it.
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nContent-Length: 2\r\n\r\n{}",
                length,
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\ncontent-length: 2\r\n\r\n{}",
                length,
            ),
            (b"HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\n{}", length),
            (b"HTTP/1.1 200 OK\r\nContent-Length: 2, 2\r\n\r\n{}", length),
            (b"HTTP/1.1 200 OK\r\nContent-Length: \r\n\r\n", length),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: \x0b2\r\n\r\n{}",
                length,
            ),
            (
                "HTTP/1.1 200 OK\r\nContent-Length: \u{3000}2\r\n\r\n{}".as_bytes(),
                length,
            ),
        ] {
            match answer_in(bad, 10) {
                Err(ureq::Error::Io(error)) => {
                    assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{bad:?}");
                    assert_eq!(error.to_string(), why, "{:?}", String::from_utf8_lossy(bad));
                }
                other => panic!("{:?}: {other:?}", String::from_utf8_lossy(bad)),
            }
        }
        // A length too long for a u64 is over the limit.
        let huge = b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999999\r\n\r\n";
        assert!(matches!(
            answer_in(huge, 10),
            Err(ureq::Error::BodyExceedsLimit(10))
        ));
        // HTTP/1.0, a name of every character a token may hold, and spaces
        // and tabs around a length, are taken.
        let fine = b"HTTP/1.0 200 OK\r\nX-a_1.2~!#$%&'*+^`|: v\r\nContent-Length: \t2 \r\n\r\n{}";
        assert_eq!(answer_in(fine, 10).unwrap(), Some((200, b"{}".to_vec())));
    }

    /// Asserts that `answer_in` refuses each of `bads` as a malformed
    /// answer, for the reason `why`.
    fn refused(bads: &[&[u8]], why: &str) {
        for bad in bads {
            match answer_in(bad, 10) {
                Err(ureq::Error::Io(error)) => {
                    assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{bad:?}");
                    assert_eq!(error.to_string(), why, "{:?}", String::from_utf8_lossy(bad));
                }
                other => panic!("{:?}: {other:?}", String::from_utf8_lossy(bad)),
            }
        }
    }

    #[test]
    fn an_answer_s_status_is_three_digits_of_a_final_answer() {
        refused(
            &[
                b"HTTP/1.1 +200 OK\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 0200 OK\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 1 OK\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 20 OK\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 65535 OK\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 042 OK\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 199 OK\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 600 OK\r\nContent-Length: 0\r\n\r\n",
                b"HTTP/1.1 2\xd9\xa000 OK\r\nContent-Length: 0\r\n\r\n",
            ],
            "the answer's status line is not one",
        );
        // Any final status, with or without a reason, is taken.
        for (fine, status) in [
            (&b"HTTP/1.1 599 Odd\r\nContent-Length: 0\r\n\r\n"[..], 599),
            (b"HTTP/1.1 200\r\nContent-Length: 0\r\n\r\n", 200),
            (b"HTTP/1.1 409 \r\nContent-Length: 0\r\n\r\n", 409),
        ] {
            assert_eq!(answer_in(fine, 10).unwrap(), Some((status, Vec::new())));
        }
    }

    #[test]
    fn an_answer_with_a_transfer_coding_fails() {
        // A transfer coding with a length is an error (RFC 9112, 6.3), and
        // the reader knows no coding without one.
        refused(
            &[
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}",
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\ntransfer-encoding: identity\r\n\r\n{}",
                b"HTTP/1.1 200 OK\r\nTRANSFER-ENCODING:\r\nContent-Length: 2\r\n\r\n{}",
            ],
            "the answer has a transfer coding",
        );
    }

    #[test]
    fn an_answer_s_head_ends_its_lines_with_crlf_alone() {
        // A bare LF or CR is neither a line's end nor in one, so it can't
        // hide a header in the value of the last.
        refused(
            &[
                b"HTTP/1.1 200 OK\r\nX: a\nContent-Length: 9\r\nContent-Length: 2\r\n\r\n{}",
                b"HTTP/1.1 200 OK\r\nX: a\rContent-Length: 9\r\nContent-Length: 2\r\n\r\n{}",
                b"HTTP/1.1 200 OK\nX: a\r\nContent-Length: 2\r\n\r\n{}",
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\r\n\r\n{}",
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\n\r\n\r\n{}",
            ],
            "the answer's line has a bare CR or LF",
        );
    }

    #[test]
    fn a_head_over_the_limit_is_refused_however_it_comes() {
        let start = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nX: ";
        // Of `size` bytes, with the blank line that ends it, and its body.
        let sent = |size: usize| {
            let pad = "a".repeat(size - start.len() - 4);
            format!("{start}{pad}\r\n\r\n{{}}").into_bytes()
        };
        for (size, taken) in [
            (ANSWER_HEAD_LIMIT - 1, true),
            (ANSWER_HEAD_LIMIT, true),
            (ANSWER_HEAD_LIMIT + 1, false),
            (ANSWER_HEAD_LIMIT + 2, false),
            (ANSWER_HEAD_LIMIT + 16 * 1024, false),
        ] {
            let sent = sent(size);
            // At once, as a pipe is read, and with the last byte of the head
            // or of the body to come.
            for piece in [sent.len(), 16 * 1024, size - 1, sent.len() - 1] {
                let read = (1..=sent.len().div_ceil(piece))
                    .map(|n| answer_in(&sent[..sent.len().min(n * piece)], 10))
                    .find(|read| !matches!(read, Ok(None)))
                    .unwrap();
                match read {
                    Ok(answer) => {
                        assert!(taken, "{size} by {piece}");
                        assert_eq!(answer, Some((200, b"{}".to_vec())));
                    }
                    Err(ureq::Error::Io(error)) => {
                        assert!(!taken, "{size} by {piece}: {error}");
                        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
                        assert_eq!(error.to_string(), "the answer's head is over 64 KiB");
                    }
                    Err(error) => panic!("{size} by {piece}: {error:?}"),
                }
            }
        }
    }

    #[test]
    fn an_answer_that_is_not_one_fails() {
        for bad in [
            &b"HTTP/1.1 200 OK\r\n\r\n"[..],
            b"HTTP/1.1 OK\r\nContent-Length: 0\r\n\r\n",
            b"SSH-2.0 200\r\nContent-Length: 0\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n",
            b"\xff\r\n\r\n",
        ] {
            let error = answer_in(bad, 10).unwrap_err();
            assert!(matches!(error, ureq::Error::Io(_)), "{bad:?}: {error:?}");
        }
        let large = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n";
        assert!(matches!(
            answer_in(large, 10),
            Err(ureq::Error::BodyExceedsLimit(10))
        ));
        // A body of the limit itself is read.
        let full = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n";
        assert!(answer_in(full, 10).unwrap().is_none());
        // A head is waited for up to 64 KiB, as the error says.
        assert!(answer_in(&vec![b'x'; 64 * 1024], 10).unwrap().is_none());
        let endless = vec![b'x'; ANSWER_HEAD_LIMIT + 1];
        assert!(answer_in(&endless, 10).is_err());
        assert!(
            answer_in(&endless[..ANSWER_HEAD_LIMIT], 10)
                .unwrap()
                .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_write_not_done_in_time_leaves_the_pipe_stuck() {
        // The child reads nothing for 1 s, and then all of the first write.
        let reads = "sleep 1; head -c 204800 > /dev/null";
        let dial = Arc::new(Dial::new("sh", "far").args(["-c", reads]));
        let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        let large = vec![b'x'; 200 * 1024];
        let start = Instant::now();
        let written = pipe.write(
            large,
            Some(Duration::from_millis(100)),
            ureq::Timeout::SendBody,
        );
        assert!(
            matches!(written, Err(ureq::Error::Timeout(ureq::Timeout::SendBody))),
            "{written:?}"
        );
        assert!(
            start.elapsed() < Duration::from_millis(900),
            "{:?}",
            start.elapsed()
        );
        // Part of the request is in the pipe, so the child cannot take
        // another.
        assert!(!Transport::is_open(&mut pipe));
        // A later write fails at once: it does not wait, nor take the
        // timed-out write's result, which comes once the child reads, as
        // its own.
        let start = Instant::now();
        let again = pipe.write(
            b"GET".to_vec(),
            Some(Duration::from_secs(5)),
            ureq::Timeout::Global,
        );
        assert!(
            matches!(again, Err(ureq::Error::Timeout(ureq::Timeout::Global))),
            "{again:?}"
        );
        let exchanged = pipe.exchange(b"GET / HTTP/1.1\r\n\r\n", Duration::from_secs(5), 10, true);
        assert!(
            matches!(exchanged, Err(ureq::Error::Timeout(_))),
            "{exchanged:?}"
        );
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "{:?}",
            start.elapsed()
        );
        assert!(!Transport::is_open(&mut pipe));
    }

    #[cfg(unix)]
    #[test]
    fn an_exchange_with_a_child_that_does_not_read_times_out() {
        // A hold's request, renewal and release: a request larger than
        // the pipe, to a child that never reads, fails at its timeout and
        // not when the child exits, at 3 s.
        let dial = Arc::new(Dial::new("sh", "far").args(["-c", "sleep 3"]));
        let mut pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        let start = Instant::now();
        let exchanged = pipe.exchange(
            &vec![b'x'; 200 * 1024],
            Duration::from_millis(300),
            10,
            true,
        );
        assert!(
            matches!(exchanged, Err(ureq::Error::Timeout(ureq::Timeout::Global))),
            "{exchanged:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_pipe_shows_its_dial_and_its_child() {
        let dial = Arc::new(Dial::new("cat", "ssh://far"));
        let pipe = Pipe::start(&dial, 1024, 1024).unwrap();
        let shown = format!("{pipe:?}");
        assert!(
            shown.starts_with("Pipe { dial: Dial {")
                && shown.contains(&format!("pid: {}", pipe.child.id())),
            "{shown}"
        );
    }
}
