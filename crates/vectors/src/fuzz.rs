//! Property tests: a property is run against inputs made from a seeded
//! generator, the same ones each time, so that a failure stays one.
//!
//! `CASES_FUZZ_RUNS` sets how many inputs each property is given, for a
//! long run, and `CASES_FUZZ_SEED` the seed of the first. Each input has a
//! seed of its own, the one after the last input's, so the seed that a
//! failure prints gives that input alone, with one run.

use std::env;
use std::thread;
use std::time::Instant;

/// A generator of numbers from a seed (`SplitMix64`). Not for secrets.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    /// The generator for `seed`.
    #[must_use]
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    /// Any number.
    pub fn number(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number from 0 to `n`, `n` itself left out; 0 when `n` is 0.
    pub fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.number() % (n.max(1) as u64)).unwrap_or_default()
    }

    /// True once in `n` times.
    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    /// One of `from`.
    ///
    /// # Panics
    ///
    /// When `from` is empty.
    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }

    /// Up to `most` of `pieces`, one after the other.
    pub fn text(&mut self, pieces: &[&str], most: usize) -> String {
        (0..self.below(most + 1))
            .map(|_| *self.pick(pieces))
            .collect()
    }
}

/// The value of the environment variable `name`, a number, or `default`.
fn var(name: &str, default: u64) -> u64 {
    match env::var(name) {
        Ok(text) => text
            .parse()
            .unwrap_or_else(|_| panic!("{name} is not a number: {text:?}")),
        Err(_) => default,
    }
}

/// Says how to run an input again when the property panics on it.
struct Failing<'a> {
    name: &'a str,
    seed: u64,
}

impl Drop for Failing<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            eprintln!(
                "{}: to run this input alone, set CASES_FUZZ_SEED={} CASES_FUZZ_RUNS=1",
                self.name, self.seed
            );
        }
    }
}

/// Runs `property`, called `name`, on `runs` inputs, or on as many as
/// `CASES_FUZZ_RUNS` says. The property makes its input from the generator
/// it is given, panics when it does not hold, and says whether the input
/// got past the parser's first refusals.
///
/// # Panics
///
/// When the property does, or when fewer than one input in 20 got that far,
/// which would leave the property next to nothing to hold for.
pub fn run(name: &str, runs: u64, property: impl Fn(&mut Rng) -> bool) {
    let (seed, runs) = (var("CASES_FUZZ_SEED", 0), var("CASES_FUZZ_RUNS", runs));
    let began = Instant::now();
    let mut deep = 0;
    for n in 0..runs {
        let seed = seed.wrapping_add(n);
        let failing = Failing { name, seed };
        deep += u64::from(property(&mut Rng::new(seed)));
        drop(failing);
    }
    eprintln!(
        "{name}: {runs} inputs, {deep} read, in {:?}",
        began.elapsed()
    );
    assert!(
        runs < 100 || deep >= runs / 20,
        "{name}: only {deep} of {runs} inputs were read"
    );
}

/// What a number in a message is changed to.
const NUMBERS: [&str; 10] = [
    "0",
    "00",
    "1",
    "+2",
    "-0",
    "-1",
    "2.0",
    "65536",
    "18446744073709551616",
    "\u{0662}",
];

/// What is put into a message: line ends, marks that parsers split on, and
/// text that is not ASCII or not UTF-8.
const PIECES: [&[u8]; 18] = [
    b"\r\n",
    b"\n",
    b"\r",
    b"\r\n\r\n",
    b"\0",
    b" ",
    b"\t",
    b":",
    b"%",
    b"%+f",
    b"\"",
    b"\\",
    b",",
    b"@",
    b"/",
    b"\xff",
    b"\xc3\xa9",
    b"\xe3\x80\x80",
];

/// Changes `message` in one to four places: a part of it cut, repeated or
/// cut off to the end, a line end swapped for another, a number for an odd
/// one, a byte for another, or a piece put in.
pub fn mutate(rng: &mut Rng, message: &mut Vec<u8>) {
    for _ in 0..=rng.below(4) {
        let from = rng.below(message.len() + 1);
        let to = (from + rng.below(9)).min(message.len());
        match rng.below(7) {
            0 => drop(message.drain(from..to)),
            1 => {
                let part = message[from..to].to_vec();
                message.splice(from..from, part);
            }
            2 => message.truncate(from),
            3 => {
                if let Some(at) = message[from..].iter().position(|&b| b == b'\n') {
                    let end = from + at;
                    let start = end - usize::from(end > 0 && message[end - 1] == b'\r');
                    let new = *rng.pick(&[&b"\n"[..], b"\r", b"\r\n", b"\r\r\n", b"\n\r"]);
                    message.splice(start..=end, new.iter().copied());
                }
            }
            4 => {
                if let Some(at) = message[from..].iter().position(u8::is_ascii_digit) {
                    let start = from + at;
                    let digits = message[start..]
                        .iter()
                        .take_while(|b| b.is_ascii_digit())
                        .count();
                    let new = rng.pick(&NUMBERS).bytes();
                    message.splice(start..start + digits, new);
                }
            }
            5 => {
                if let Some(byte) = message.get_mut(from) {
                    *byte = rng.number().to_le_bytes()[0];
                }
            }
            _ => {
                let piece = *rng.pick(&PIECES);
                message.splice(from..from, piece.iter().copied());
            }
        }
    }
}
