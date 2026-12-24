# cases

The human-in-the-loop tool in your automated workflows: one inbox for the questions your coding agents need you to answer.

Coding agents stop to ask things: which option to take, whether a script may run, whether finished work is right. Each one asks in its own terminal and waits there. With a few agents running, a question can sit for hours in a pane you aren't looking at, and when the session ends, the question and your answer go with it.

With cases, the agent opens a case instead and waits in the background. You answer every agent's questions from one inbox, in the browser or the terminal. The agent picks up the answer, acts on it, and closes the case with what it did, so each question, answer and outcome stays on record. It works with Claude Code, Codex and pi through a skill that cases installs.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/inbox-dark.png">
  <img alt="The web inbox: cases grouped by blocking, today and in flight, with a decision open and its options beside it" src="docs/images/inbox-light.png">
</picture>

## How it works

1. The agent opens a case: a decision, scripts to approve, work to sign off, a blocker, a question, or something you should know.
2. The agent waits in the background with `cases wait`.
3. You answer in the web inbox (`cases serve`) or the terminal inbox (`cases tui`).
4. The agent picks up your answer, acts on it, and closes the case with the outcome.

## Install

With Homebrew, on macOS or Linux:

```sh
brew install ryanlewis/tap/cases
```

This installs a cask, so on Linux it needs a recent Homebrew.

By hand, from the latest release. This needs the GitHub CLI, `gh`, installed and logged in. Set `target` to your machine's: `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-musl` or `aarch64-unknown-linux-musl`.

```sh
version=$(gh release list --repo ryanlewis/cases --limit 1 --json tagName -q '.[0].tagName' | sed 's/^v//')
target=aarch64-apple-darwin
cd "$(mktemp -d)"
gh release download "v$version" --repo ryanlewis/cases \
  --pattern "cases-$version-$target.tar.gz" --pattern SHA256SUMS
shasum -a 256 -c --ignore-missing SHA256SUMS &&
  mkdir -p ~/.local/bin &&
  tar -xzf "cases-$version-$target.tar.gz" -C ~/.local/bin cases &&
  cases --version
```

The install stops if the checksum doesn't match. On Linux without `shasum`, use `sha256sum -c --ignore-missing SHA256SUMS`. `~/.local/bin` must be on your `PATH`. The macOS binaries are signed and notarised.

From source, with Rust (rustup installs the toolchain in `rust-toolchain.toml` on the first build):

```sh
git clone https://github.com/ryanlewis/cases.git
cd cases
cargo install --locked --path crates/cli
```

The binary includes SQLite and the web inbox, so nothing else needs installing.

Then install the skill for each agent you use. It tells the agent when to open a case, how to wait, and how to act on the answer. Run it again after you upgrade cases.

```sh
cases skill install claude    # or: codex, pi
```

## Try it in a minute

This plays both sides in one shell, on a throwaway store:

```sh
export CASES_STORE="$(mktemp -d)/try.db"
unset CASES_FORWARD   # a forward would win over CASES_STORE

# Agent: open a decision, then wait for the answer in the background.
id=$(cases open --kind decision --urgency blocking --title "Pin bun or float?" \
  --body "Pin bun to 1.2.3, or float it and fix the lockfile when it breaks?" \
  --option "Pin to 1.2.3" --option "Float and fix the lockfile" --recommend 1)
cases wait --id "$id" --since "$id" --timeout 2h > answered.jsonl &

# You: answer it. `cases serve` shows the same case in the browser.
cases answer "$id" --option 1 --note "Revisit after 1.3"
wait
cat answered.jsonl

# Agent: record that it read the answer, then close the case with the outcome.
cases pickup "$id" --by bun-pins
cases close "$id" --outcome "Pinned in #12."
cases show "$id"
```

The throwaway store is in a temporary directory, which your system clears in time. Close the shell to go back to your own store, or your forward.

`--since "$id"` makes `wait` count an answer that lands before it starts. An agent can open, wait and pick up in one command: `cases open … --worker NAME --wait`.

A case id is a short code such as `UkLWZ`. Lists show it with a slug of the title, such as `UkLWZ-pin-bun-or-float`; every command ignores the slug.

### A demo inbox

To show someone cases with a full inbox, paste this prompt into a coding agent that has the skill installed. It works on a throwaway store, so nothing lands in your own inbox.

```text
Set up a demo cases inbox I can show someone. Keep it out of my real inbox: make a throwaway store with `store="$(mktemp -d)/demo.db"` and pass `--store "$store"` to every cases command.

Open about 10 realistic cases from a few made-up agents on one project, so the inbox looks like a real day: at least one of each kind (a decision with options and a recommendation, an approval with two or three rows, a signoff, a briefing, a stuck, a question and an fyi), with a mix of blocking, today and whenever urgencies, and labels. `cases open --help` and `cases skill show --reference kinds` give the flags. Then send one message as me with `cases message --as demo`. Don't wait on any of them.

Then start `cases serve --store "$store" --listen 127.0.0.1:7399 --no-open` in the background and give me the link from `cases inbox --store "$store" --print`.
```

To use it for real, keep an inbox running, with `cases serve` in a terminal or `cases service install` to start it at login, and install the skill. Your agents then open cases on their own.

## Answering

**In the browser.** `cases serve` runs the web inbox at `http://127.0.0.1:7337/` and opens it. It updates as cases arrive, and refuses an answer to a question that changed while you were reading it. `cases inbox [ID]` opens it, or one case in it. See [docs/web-inbox.md](docs/web-inbox.md).

Besides daylight, the default look shown above, the web inbox has two more looks, mono and keel, each in light and dark. Choose one under **options** at the top right of the inbox; the choice is kept in that browser.

<table>
<tr><th>mono</th><th>keel</th></tr>
<tr>
<td><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/inbox-mono-dark.png">
  <img alt="The web inbox in the mono look" src="docs/images/inbox-mono-light.png">
</picture></td>
<td><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/inbox-keel-dark.png">
  <img alt="The web inbox in the keel look" src="docs/images/inbox-keel-light.png">
</picture></td>
</tr>
</table>

**In the terminal.** `cases tui` shows the same inbox in the terminal. See [docs/terminal-inbox.md](docs/terminal-inbox.md).

## Kinds of case

| Kind | For | You answer with |
| --- | --- | --- |
| `decision` | choosing between options | an option, which the agent may recommend, or "other" with a note |
| `approval` | running scripts or gated actions | approve, hold or reject for each row |
| `signoff` | finished work that needs accepting | accept, or changes with a note |
| `stuck` | a blocked agent | guidance, or park the case until later |
| `question` | a question answered in words | a reply |
| `fyi` | something you should know | an acknowledgement |
| `briefing` | finished work, shown as a short document | accept, or send back with a reason, and file any of what it left out |
| `message` | an instruction you send to an agent session | nothing: the agent acts on it and closes it |

You can also drop a case an agent opened, which tells the agent to stop the work. Urgency is `blocking`, `today` or `whenever`, and orders the inbox.

## Commands

| Who runs it | Commands |
| --- | --- |
| The agent | `open`, `wait`, `pickup`, `close`, `note`, `doing` |
| You | `answer`, `serve`, `tui`, `inbox`, `message`, `park`, `resume`, `sweep`, `prune`, `service` |
| Either | `amend`, `withdraw` (you add `--as NAME`), `list`, `show`, `status`, `config`, `skill` |

`cases <command> --help` documents each command and its flags. `cases skill show` prints the skill the agent reads.

## What it isn't

- Not an agent runner: your agents run as they do now, and call cases when they need you.
- Not a chat: each case is one question with one answer.
- Not a task tracker: a case closes once the agent has acted on it.
- Not multi-user or hosted: it is one person's inbox, kept on one machine.

## Where cases are kept

Cases live in one SQLite file, `~/.local/share/cases/cases.db` by default. The store keeps every event as it was written. A new store file is readable only by you (`0600`). No server is needed. To use another file, or set defaults for flags, see [docs/configuration.md](docs/configuration.md).

## Other machines

The store can live on one machine and be used from others. Set `forward = "ssh://host"` in the config file, and every command sends its store calls over ssh to the store on that host. You can also forward through a command of your own, or over HTTP on a tailnet. See [docs/remote.md](docs/remote.md).

## Security

`cases serve` listens only on loopback and refuses requests for any host name it doesn't expect. To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Development

The code's layout and the checks CI runs are in [docs/development.md](docs/development.md).

## License

MIT
