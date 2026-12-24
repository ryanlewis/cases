# The terminal inbox

`cases tui` shows the inbox in the terminal: the list of cases on the left and the selected case on the right. It has the same five filters as the [web inbox](web-inbox.md): inbox, in flight, done, all and briefings. It reads the store again every second, or a [forwarded store](remote.md) when it changes. On a narrow terminal it shows one pane at a time.

`cases tui ID` shows only that case, and exits once it is no longer open: 0 when you answered or parked it, 3 when it was withdrawn, 2 when you quit without answering. An agent can use it to put one case in front of you in a terminal pane of its own.

## Moving around

| Key | Does |
| --- | --- |
| `j`, `k` | move through the list |
| `l` | read the case; Esc goes back |
| `[`, `]` | change the filter |
| `f` | on the briefings filter, fold or show the answered briefings |
| Space | scroll the case |
| `s` | hide or show the stats strip |
| Ctrl+K | open the command palette, which finds and runs any action by name |
| `?` | list the keys |
| `q` | quit |

The footer shows where the keys act and where Tab takes them next.

## Answering

The answer form is at the foot of the case.

- From the list, a number answers the selected case: a decision's option; 1 to accept a signoff or briefing and 2 for changes or to send it back; on an approval, 1, 2 or 3 to approve, hold or reject the current row and move to the next.
- On an approval, `j` and `k` move between rows, and `y`, `h` and `x` also approve, hold or reject.
- `n` goes to the note. Enter, Tab or `a` goes into the answer.
- In the answer, Tab moves through its parts and back to the list. Its buttons are one stop, and Left and Right move along them. Enter sends or presses the button.
- Shift+Enter, where the terminal reports it, or Alt+Enter adds a line.
- Ctrl+E writes a reply or note in `$VISUAL`, or else `$EDITOR`.
- `p` parks a stuck case, `r` resumes a parked one, and `w` withdraws an answered one from its agent.

If the case changed since you started answering, the send is refused and the form keeps what you typed.

## Messages to agents

`m` writes a message to an agent session. Pick a session that is listening now by its number, or type a worker name or a `#label`. `e` edits a message no agent has picked up yet, and `w` takes one back.

## The stats strip

A strip under the filters shows the cases opened and answered on each of the last 14 days (UTC) and the median time to answer. It hides itself on a terminal under 24 rows.

Where the terminal draws kitty graphics, as kitty, Ghostty and Rex do, the strip is a small bar chart; elsewhere it is text. The config file's `tui-stats` sets how it starts: `auto` (the default), `text`, or `off` for hidden.

## Copying text

Press and drag over the list or the case to select text, and let go to copy it. A click is still a click, and Esc clears the selection.

The copy goes to the system clipboard by OSC 52, which the terminal has to allow. Under tmux, set `set -g set-clipboard on`. In most terminals, holding Shift while you drag gives the terminal's own selection instead.

## herdr

Inside [herdr](https://herdr.dev), the pane shows as blocked while cases wait on you.
