//! Properties of the request reader, over requests made at random and then
//! damaged.

use cases_vectors::fuzz::{Rng, mutate, run};

use super::*;

/// Input that comes in pieces, as a pipe gives it, with a read interrupted
/// now and then.
struct Pieces<'a> {
    left: &'a [u8],
    piece: usize,
    rng: Rng,
}

impl BufRead for Pieces<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.piece == 0 {
            if self.rng.one_in(8) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.piece = (1 + self.rng.below(12)).min(self.left.len());
        }
        Ok(&self.left[..self.piece])
    }

    fn consume(&mut self, n: usize) {
        self.left = &self.left[n..];
        self.piece -= n;
    }
}

impl io::Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

/// All that reading requests from `input` gives, up to the end or a request
/// that cannot be read.
fn read_all(input: &mut impl BufRead) -> Vec<Read> {
    let mut all = Vec::new();
    loop {
        let one = read(input).unwrap();
        let last = !matches!(one, Read::Request(_));
        all.push(one);
        if last {
            return all;
        }
    }
}

/// `text` percent-encoded: each byte that must be, and some that need not.
fn encoded(rng: &mut Rng, text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        let plain = byte.is_ascii_alphanumeric() || b"-._~".contains(&byte);
        if plain && !rng.one_in(8) {
            out.push(char::from(byte));
        } else if rng.one_in(2) {
            let _ = write!(out, "%{byte:02X}");
        } else {
            let _ = write!(out, "%{byte:02x}");
        }
    }
    out
}

const TEXT: [&str; 16] = [
    "a", "Z", "9", "-", "+", " ", "%", "%2", "&", "=", "?", "/", "\n", "\0", "é", "日",
];

/// `name` in some mix of cases, with `value` after it and white space
/// around that.
fn header(rng: &mut Rng, name: &str, value: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if rng.one_in(4) {
                c.to_ascii_uppercase()
            } else {
                c
            }
        })
        .collect();
    let (before, after) = (rng.text(&[" ", "\t"], 2), rng.text(&[" ", "\t"], 1));
    format!("{name}:{before}{value}{after}")
}

/// A request, as it is sent and as it should read.
fn request(rng: &mut Rng) -> (Vec<u8>, Request) {
    let method = *rng.pick(&["GET", "POST", "PUT", "DELETE"]);
    let path = format!("/{}", rng.text(&["v1", "/", "a", "%20", "~"], 6));
    let query: Vec<(String, String)> = (0..rng.below(4))
        .map(|_| (rng.text(&TEXT, 4), rng.text(&TEXT, 8)))
        .collect();
    let mut target = path.clone();
    for (n, (name, value)) in query.iter().enumerate() {
        target.push(if n == 0 { '?' } else { '&' });
        target.push_str(&encoded(rng, name));
        target.push('=');
        target.push_str(&encoded(rng, value));
    }
    let body: Vec<u8> = (0..rng.below(20))
        .map(|_| *rng.pick(b"{}\r\n\"aG\xff"))
        .collect();
    let content_type = rng.one_in(2).then(|| "application/json".to_owned());
    let agent = rng.one_in(2).then(|| "cases/0.1.0 é".to_owned());
    let old = rng.one_in(4);
    let connection = *rng.pick(&[None, Some("close"), Some("keep-alive"), Some("x, Close")]);

    let mut lines = Vec::new();
    if !body.is_empty() || rng.one_in(2) {
        lines.push(header(rng, "content-length", &body.len().to_string()));
    }
    if let Some(value) = &content_type {
        lines.push(header(rng, "content-type", value));
    }
    if let Some(value) = &agent {
        lines.push(header(rng, "user-agent", value));
    }
    if let Some(value) = connection {
        lines.push(header(rng, "connection", value));
    }
    if rng.one_in(2) {
        lines.push(header(rng, "x-content-length", "7"));
    }
    let turn = rng.below(lines.len());
    lines.rotate_left(turn);
    let version = if old { "HTTP/1.0" } else { "HTTP/1.1" };
    lines.insert(0, format!("{method} {target} {version}"));
    lines.push(String::new());

    let mut sent = rng.text(&["\r\n", "\n"], 1).into_bytes();
    for line in lines {
        sent.extend(line.bytes());
        sent.extend(if rng.one_in(8) { &b"\n"[..] } else { b"\r\n" });
    }
    sent.extend(&body);
    let close = match connection {
        Some("keep-alive") => false,
        Some(_) => true,
        None => old,
    };
    let read = Request {
        method: method.to_owned(),
        path,
        query,
        content_type,
        body,
        close,
        agent,
    };
    (sent, read)
}

/// Some requests, one after the other, most of them damaged.
fn requests(rng: &mut Rng) -> Vec<u8> {
    let mut sent = Vec::new();
    for _ in 0..=rng.below(3) {
        sent.extend(request(rng).0);
    }
    if !rng.one_in(4) {
        mutate(rng, &mut sent);
    }
    sent
}

fn shown(bytes: &[u8]) -> String {
    bytes.escape_ascii().to_string()
}

#[test]
fn a_request_reads_as_it_was_sent() {
    run("a request reads as it was sent", 2_000, |rng| {
        let (sent, want) = request(rng);
        let mut left = &sent[..];
        let got = read(&mut left).unwrap();
        assert_eq!(got, Read::Request(want), "{}", shown(&sent));
        assert!(left.is_empty(), "{}", shown(&sent));
        true
    });
}

#[test]
fn a_request_reads_the_same_however_it_comes() {
    run("a request reads the same however it comes", 2_000, |rng| {
        let sent = requests(rng);
        let mut left = &sent[..];
        let want = read_all(&mut left);
        let mut pieces = Pieces {
            left: &sent,
            piece: 0,
            rng: rng.clone(),
        };
        assert_eq!(read_all(&mut pieces), want, "{}", shown(&sent));
        // What a request that cannot be read leaves unread is the same too.
        assert_eq!(pieces.left, left, "{}", shown(&sent));
        want.len() > 1
    });
}

#[test]
fn two_requests_in_a_row_read_as_each_alone() {
    run("two requests in a row read as each alone", 2_000, |rng| {
        let (first, second) = (requests(rng), requests(rng));
        let mut left = &first[..];
        let Read::Request(one) = read(&mut left).unwrap() else {
            return false;
        };
        let first = &first[..first.len() - left.len()];
        let both = [first, &second].concat();
        let mut want = vec![Read::Request(one)];
        want.extend(read_all(&mut &second[..]));
        assert_eq!(read_all(&mut &both[..]), want, "{}", shown(&both));
        true
    });
}

/// `text` decoded an escape at a time: a `%` and two hex digits, both cases
/// of them, and anything else kept.
fn decoded(text: &str) -> String {
    let hex = |b: u8| {
        char::from(b)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    };
    let mut out = Vec::new();
    let mut left = text.as_bytes();
    while let [first, rest @ ..] = left {
        left = rest;
        let escape = match rest {
            [a, b, after @ ..] if *first == b'%' => hex(*a).zip(hex(*b)).map(|pair| (pair, after)),
            _ => None,
        };
        if let Some(((high, low), after)) = escape {
            out.push(high * 16 + low);
            left = after;
        } else {
            out.push(*first);
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[test]
fn an_escape_is_a_percent_and_two_hex_digits() {
    let pieces = [
        "%", "%", "+", "-", "f", "0", "A", "g", " ", "%c3%a9", "é", "%é",
    ];
    run("an escape is two hex digits", 5_000, |rng| {
        let text = rng.text(&pieces, 8);
        assert_eq!(decode(&text), decoded(&text), "{text:?}");
        text.contains('%')
    });
}
