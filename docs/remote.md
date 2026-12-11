# Using one store from several machines

The store can live on one machine, the host, and be used from others. A forwarded command sends its store calls to the store on the host. The web inbox and `cases serve` run on the host, where the store is.

There are three ways to forward:

| Forward | Goes over | Auth |
| --- | --- | --- |
| `ssh://[user@]host[:port]` | ssh, to `cases dial-stdio` on the host | your ssh keys and config |
| `exec:<command>` | a command of yours that runs `cases dial-stdio` on the host | whatever the command uses |
| `http://host[:port]` | HTTP, to `cases serve` on the host, on a tailnet | a token, or a Tailscale login |

Set it as `forward` in the config file or as `$CASES_FORWARD`. `$CASES_FORWARD` comes before `$CASES_STORE`, the config file's `forward` before its `store`, and `--store` before both. `--store ssh://host` and `--store exec:<command>` forward one command; `--store` doesn't take `http://`.

## Over ssh

1. Install cases on the host, on the `PATH` of a non-interactive shell.
2. Make sure ssh to the host works without a prompt: use a key (an ssh agent is fine), and ssh to the host once to accept its host key.
3. On the other machine, set the forward:

   ```toml
   # ~/.config/cases/config.toml
   forward = "ssh://devbox"
   ```

Every command then runs `ssh devbox cases dial-stdio`, which opens the store on the host, and talks to it over the pipe. Nothing listens on the network.

How ssh is run:

- With `BatchMode=yes`, so it never prompts. A password, a key's passphrase or an unknown host key fails the command.
- With `ConnectTimeout=10`, which wins over a `ConnectTimeout` in your ssh config. Each try gives up if the host hasn't connected and finished ssh's handshake in 10 seconds. `cases open` tries once, so it fails in about 10 seconds. A command that reads the store tries three times, so it fails in about 33.
- The timeout doesn't cover what comes after the handshake, such as a slow login. The 30-second limit on each request ends that.

## Over a command of your own

Give the whole command that runs `cases dial-stdio` next to the store, after `exec:`:

```toml
forward = "exec:docker exec -i box cases dial-stdio"
# or: "exec:kubectl exec -i pod -- cases dial-stdio"
# or an ssh with options of your own
```

cases runs it with `sh -c`, so quote as you would at a shell, and talks to it over its stdin and stdout. The command must not prompt or write anything else to stdout.

## Over HTTP on a tailnet

This skips ssh between machines on a tailnet. `cases serve` on the host answers the store routes next to the inbox.

1. On the host, put serve behind `tailscale serve` on a port of its own, over plain HTTP. WireGuard encrypts it on the tailnet.

   ```sh
   tailscale serve --bg --http=7338 http://127.0.0.1:7337
   ```

2. On the host, make a token and give it to serve. A token is at least 32 characters of letters, digits and `-._~+/=`.

   ```sh
   openssl rand -hex 32 > ~/.config/cases/store-tokens
   chmod 600 ~/.config/cases/store-tokens
   ```

   ```toml
   # ~/.config/cases/config.toml on the host
   store-tokens-file = "~/.config/cases/store-tokens"
   ```

   Instead of a token, you can let in Tailscale users with serve's `tailscale-logins`. A tagged device has no login, so it needs a token.

3. Restart serve on the host.
4. On the other machine, put the same token in a file, `chmod 600` it, and point the forward at the host:

   ```toml
   # ~/.config/cases/config.toml on the other machine
   forward = "http://devbox.example.ts.net:7338"
   forward-token-file = "~/.config/cases/forward-token"
   ```

   `$CASES_FORWARD_TOKEN_FILE` also sets the token file. `forward = "http://…"` is read only from the config file and `$CASES_FORWARD`.

Use plain HTTP only over a tailnet: anywhere else the token would go in the clear. `https://` needs a build with the `remote` feature, which a release leaves out.

### Security of the store routes

- A store route called straight on serve's loopback address needs nothing, as the inbox doesn't.
- A store route through the proxy, which sets `X-Forwarded-Host`, or by a Host in `allow-hosts`, is let in only with a token from serve's `store-tokens-file` as its bearer token, or from a Tailscale login in serve's `tailscale-logins`. With neither set, nothing gets in through the proxy.
- Each token file holds tokens one to a line. Blank lines and `#` comments are skipped. Keep the files private (`chmod 600`).
- Serve compares tokens in constant time and never logs them.
- Serve refuses a request `tailscale funnel` passes on, and any request a browser sends (it carries `Origin` or `Sec-Fetch-Site`), so no web page can reach the store routes.
- Plain HTTP is fine here, unlike the inbox's writes, which must come from `https://` for the browser's origin check. The store routes have no browser and no cookie, and each request names who it is from.

## What works differently on a forwarded store

- When serve on the host has `allow-hosts`, a forwarded `cases show` and `cases inbox --print` give its link, so a case's page opens from here. Without it they give none.
- `cases sweep --stale-briefings` is refused. The age is the host's `briefing-close-after`, and serve on the host closes stale briefings each hour, so run it there.
- A `wait --pickup` holds its locks on the host. Over HTTP it holds them on a 30-second lease by an id, renewed every 10 seconds, since a proxy keeps no connection for it. The wait lets them go when it ends.

### Signals during `wait --pickup`

Ctrl-C, SIGTERM and SIGHUP let the locks go before the wait ends. The wait names on stderr any case it had picked up and not yet printed, one line each, so a script around it can find them:

```
warning: <id>: picked up, but not printed: a signal ended the wait
```

A case whose pickup got no answer may or may not be picked up until the wait takes it, or finds it is not its own. It is named the way the wait's own end names it:

```
warning: <id>: may be picked up, but not printed: a signal ended the wait
```

On Linux, a signal the wait was started with ignored, as `nohup` ignores SIGHUP, stays ignored. Elsewhere SIGHUP is not caught at all, so `nohup` works, but a closed terminal leaves the locks until their lease runs out. An ignored SIGINT or SIGTERM is caught there as any other.
