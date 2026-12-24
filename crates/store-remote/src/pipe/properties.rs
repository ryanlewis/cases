//! Properties of the answer reader, over answers made at random and then
//! damaged.

use cases_vectors::fuzz::{Rng, mutate, run};

use super::{ANSWER_HEAD_LIMIT, answer_in};

/// What `got` reads as, with the error as text, to compare.
fn read(got: &[u8], limit: u64) -> Result<Option<(u16, Vec<u8>)>, String> {
    answer_in(got, limit).map_err(|error| error.to_string())
}

/// An answer, as it is sent and as it should read.
fn answer(rng: &mut Rng) -> (Vec<u8>, (u16, Vec<u8>)) {
    let status = u16::try_from(200 + rng.below(400)).unwrap();
    let body: Vec<u8> = (0..rng.below(20))
        .map(|_| *rng.pick(b"{}\r\n\"aH\xff"))
        .collect();
    let version = rng.pick(&["1.0", "1.1"]);
    let reason = rng.text(&[" ", "OK", "é"], 3);
    let space = rng.text(&[" ", "\t"], 2);
    let mut lines = vec![
        format!("Content-Length:{space}{}{space}", body.len()),
        "content-type: application/json".to_owned(),
        "x-content-length: 7".to_owned(),
    ];
    lines.truncate(1 + rng.below(3));
    let turn = rng.below(lines.len());
    lines.rotate_left(turn);
    let head = format!(
        "HTTP/{version} {status} {reason}\r\n{}\r\n\r\n",
        lines.join("\r\n")
    );
    ([head.as_bytes(), &body].concat(), (status, body))
}

#[test]
fn an_answer_reads_as_it_was_sent_whatever_follows() {
    run("an answer reads as it was sent", 2_000, |rng| {
        let (mut sent, want) = answer(rng);
        assert_eq!(read(&sent, 20), Ok(Some(want.clone())), "{sent:?}");
        let mut next = answer(rng).0;
        mutate(rng, &mut next);
        sent.extend(next);
        assert_eq!(read(&sent, 20), Ok(Some(want)), "{sent:?}");
        true
    });
}

#[test]
fn part_of_an_answer_reads_as_nothing_yet_or_as_the_whole_does() {
    run("part of an answer reads as the whole", 2_000, |rng| {
        let mut sent = answer(rng).0;
        // Once in a while, with a head about as long as one may be.
        let long = rng.one_in(200);
        if long {
            let head = sent.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let pad = ANSWER_HEAD_LIMIT - head - "\r\nx: ".len() - 12 + rng.below(17);
            let header = format!("\r\nx: {}", "a".repeat(pad));
            sent.splice(head..head, header.bytes());
        }
        if !rng.one_in(8) {
            mutate(rng, &mut sent);
        }
        let limit = *rng.pick(&[5, 20, crate::ANSWER_LIMIT]);
        let whole = read(&sent, limit);
        // Where the answer ends, when there is all of one.
        let head = sent.windows(4).position(|w| w == b"\r\n\r\n");
        let end = match (&whole, head) {
            (Ok(Some((_, body))), Some(head)) => head + 4 + body.len(),
            _ => sent.len(),
        };
        let mut cuts = vec![end.saturating_sub(1), end, head.unwrap_or_default() + 3];
        // A long one is slow to read, so it is cut in fewer places.
        cuts.extend((0..if long { 1 } else { 12 }).map(|_| rng.below(sent.len())));
        cuts.extend([ANSWER_HEAD_LIMIT, ANSWER_HEAD_LIMIT + 1]);
        for cut in cuts.into_iter().filter(|cut| *cut <= sent.len()) {
            let part = read(&sent[..cut], limit);
            assert!(
                part == whole && (cut >= end || !matches!(whole, Ok(Some(_))))
                    || part == Ok(None) && (cut < end || whole == Ok(None)),
                "{} cut at {cut} of {}: {part:?}, not {whole:?}",
                sent[..sent.len().min(400)].escape_ascii(),
                sent.len()
            );
        }
        matches!(whole, Ok(Some(_)))
    });
}
