# The web inbox

`cases serve` runs the web inbox over the store at `http://127.0.0.1:7337/` and opens it in your browser. It listens only on loopback. `--listen` sets another loopback address, and `--no-open` starts it without opening the browser.

- `cases status` prints where serve is running, and exits 1 when it isn't.
- `cases inbox` opens the running inbox, and `cases inbox ID` opens one case in it. `cases inbox --print [ID]` prints the address instead.
- `cases service install` runs serve as a user service that starts at login: launchd on macOS (`sh.cases.serve`), systemd on Linux (`cases-serve.service`). `cases service` reports whether it is installed, loaded and answering, and `cases service uninstall` removes it.

## The list

The list has five filters:

| Filter | Shows |
| --- | --- |
| inbox | open and parked cases, grouped by urgency; the default |
| in flight | cases answered and waiting for the agent, or picked up by it, and messages you sent that no agent has picked up yet; not briefings |
| done | closed and withdrawn cases |
| all | every case |
| briefings | briefings, until they are closed or withdrawn; open briefings show here and not in the inbox |

Each card says what the case asks. The page follows the store: a new case, a note or an amend shows up without a reload.

## A case

The selected case shows its body as markdown, its properties, its thread, and a form that fits its kind.

If the question changes while you are answering it, the inbox refuses the send and shows the case again, so you never answer a question you haven't read.

## Messages to agents

The **message** link in the header opens a composer. Pick an agent session that is listening, or type a worker name or a label, and write the instruction. A case from an agent also has a link to message that agent about it. `cases message` does the same from the command line.

## Keys

| Key | Does |
| --- | --- |
| `j`, `k` | move through the list |
| `1` to `9` | choose an option |
| `n` | go to the note |
| Cmd+Enter or Ctrl+Enter | send |
| `?` | list the keys |

Only the send keys work while you are typing in a field. Hints show each key where it works.

## Options

The **options** dialog keeps its settings in the browser:

- Appearance: the look (mono, daylight or keel), the theme (system, light or dark), the prose face, the text size, and whether long lines in code scroll or wrap.
- Behaviour: whether links to other sites open in a new tab, desktop notifications (off, blocking cases, or every case), key hints, and whether approvals start with approve selected.

On a narrow window, such as a phone's, the inbox shows one column.

## Reaching the inbox from your other devices over Tailscale

Serve stays on loopback. `tailscale serve` puts it on your tailnet over HTTPS.

1. On the machine running serve, proxy it:

   ```sh
   tailscale serve --bg --https=7337 http://127.0.0.1:7337
   ```

2. Name that host in the config file, as the browser sends it (`host:port`; leave out `:443`). Put the tailnet name first.

   ```toml
   # ~/.config/cases/config.toml
   allow-hosts = ["devbox.example.ts.net:7337"]
   tailscale-logins = ["you@github"]   # optional: only these Tailscale users
   ```

3. Restart serve, or the service. Serve reads both keys when it starts.

With `allow-hosts` set, the links cases gives name its first entry over HTTPS, such as `https://devbox.example.ts.net:7337/cases/UkLWZ-pin-bun`, so a link opened on another device reaches the inbox. These links are the `url` of `cases show` and the API, `cases inbox --print`, and the case in a notification. Plain `cases inbox` still opens the loopback address on this machine, and `cases status` still prints the loopback address. The instance file records both, as `url` and `link`.

### What serve lets through

- Without `allow-hosts`, serve refuses any Host but its loopback address, so a rebound DNS name can't read it.
- A write through an allowed host must come from `https://` that host, and still carries the inbox's token.
- With `tailscale-logins` set, serve refuses a request through an allowed host unless its `Tailscale-User-Login` header names one of them. `tailscale serve` sets that header for a tailnet user; a tagged device sends none.
- With `tailscale-logins` set, a request that came through `tailscale serve`, which always sets `X-Forwarded-Host`, needs a login whatever its Host. A request made straight to the loopback address needs none.
- Anything that can reach `127.0.0.1:7337` directly can send `Tailscale-User-Login` too, so the check means something only because serve is on loopback.
- Serve refuses any request `tailscale funnel` passes on (it carries `Tailscale-Funnel-Request`), so the inbox is never served to the internet.
