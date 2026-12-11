# Configuration

## Which store a command uses

A command uses the first of these that is set:

1. `--store FILE`
2. `$CASES_FORWARD`, a store on another machine (see [remote.md](remote.md))
3. `$CASES_STORE`
4. the config file's `forward`
5. the config file's `store`
6. `$XDG_DATA_HOME/cases/cases.db`, or `~/.local/share/cases/cases.db`

A relative `$XDG_DATA_HOME`, `$XDG_CONFIG_HOME` or `$XDG_STATE_HOME` counts as unset, as the XDG Base Directory spec says, and so does a relative `$HOME`.

On Linux and macOS a new store is readable only by you: the file is `0600`, and any directory cases makes for it `0700`. A store or directory that already exists keeps its mode.

## The config file

The config file supplies defaults for flags, such as the store, serve's address and the name your answers are written as. It is `$CASES_CONFIG`, else `$XDG_CONFIG_HOME/cases/config.toml`, else `~/.config/cases/config.toml`. `--config PATH` names another.

```sh
cases config path   # the file in use, and whether it exists
cases config init   # write a commented template
cases config show   # every default in use, and where it came from
```

The keys:

| Key | Sets |
| --- | --- |
| `store` | the store file |
| `forward` | a store on another machine: `ssh://`, `exec:` or `http://` (see [remote.md](remote.md)) |
| `forward-token-file` | the token a forward over HTTP sends |
| `name` | who your answers are written as |
| `listen` | serve's loopback address; `127.0.0.1:7337` by default |
| `no-open` | `true` stops serve opening the browser |
| `allow-hosts` | host names serve answers to besides loopback (see [web-inbox.md](web-inbox.md)) |
| `tailscale-logins` | the Tailscale users let in through an allowed host |
| `store-tokens-file` | the tokens serve accepts on the store routes |
| `prune-age` | the default `--age` of `cases prune`; `720h` by default |
| `mood` | the default `--mood` of `cases wait`: `eager`, `steady` or `patient`; `eager` by default |
| `briefing-close-after` | how long a picked-up briefing stays open before serve closes it; `7d` by default |
| `tui-stats` | how the terminal inbox's stats strip starts: `auto`, `text` or `off` |

`cases config show` lists every key, with its value and its source. With a forward set, it also says which store commands use, and what that store wins over. A build with the `remote` feature also lists `server`, `default-store` and `token-file`. A release leaves that feature out, so it lists them only when one is set, and warns that a server set there is refused.

## Briefings left open

An agent closes its briefings once it has acted on your answer. `cases serve` closes any briefing left picked up for longer than `briefing-close-after` as expired, with an outcome that says why, such as "closed after 7 days picked up".

- Serve checks when it starts, then each hour.
- The close wakes no agent's wait.
- `briefing-close-after = "off"` turns it off.
- `cases sweep --stale-briefings` does the same by hand. It prints what it would close, and closes them only with `--yes`.

## Durations

Durations, in the config file and in flags, take `d` for days, `h` for hours, `m` for minutes and `s` for seconds, such as `7d`, `720h` or `30s`.
