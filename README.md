# gf

Make videos with your Google Flow credits from the terminal: a single Rust binary that drives
[Google Flow](https://flow.google.com) with your own Google account.

gf talks to Flow's `batchexecute` RPCs over plain HTTPS. The only thing it needs a browser for is
the single-use reCAPTCHA Enterprise token every generation carries, which only Google's own script
on a real Flow page can mint: gf starts your installed Google Chrome headless for that, through a
minimal DevTools client. No Python, Node or Playwright.

Design: RFC-50 in Clade (`clade read RFC-50`).

## Status

M0 (protocol and spike) is in place:

| Command | What it does | Spends |
|---|---|---|
| `gf auth login\|status\|list\|use\|logout` | Sign in once in a Chrome window; profiles per Google account | nothing |
| `gf credits` | Credit balance | nothing |
| `gf models` | Flow's live model catalog, with retirement dates | nothing |
| `gf project list\|create\|rename\|rm` | Projects (no browser needed) | nothing |
| `gf upload FILE` | Upload an image, print its media id | nothing |
| `gf image gen PROMPT [--ref …]` | Generate 1–4 images, optionally from reference images | daily image quota |
| `gf dev capture` | Record Flow's real request frames (redacted JSONL) | whatever you click |
| `gf dev catalog` | Save the raw model catalog for cost analysis | nothing |
| `gf dev mint-probe` | Measure headless token acceptance | daily image quota |

Video generation (`video gen`, status/wait/download, 1080p upscale) and the `film` pipeline are
the next milestones. See [docs/live-measurement.md](docs/live-measurement.md) for the live checks
that close M0.

## Install

```bash
make install          # cargo install --path apps/cli --locked
gf auth login         # sign in, wait for Flow to load, then quit that Chrome
gf credits
gf image gen "a hot air balloon over Tokyo at sunrise" -a 16:9 -n 2
```

Requires Google Chrome (set `chromePath` in `~/.config/gf/config.yaml` or `GF_CHROME` if it is not
in the usual place).

## Safety rules

- A token-bearing write is sent **once**. Only Flow's explicit "unusual activity" refusal with no
  generation record proves nothing was billed; that one is retried once, from a fresh browser.
  Anything else after the send exits 13 (`charged: maybe`) and is never resent.
- Every error in `--json` mode carries `class`, `charged` and `nextAction`.
- Request shapes that were never measured on the live service are refused unless
  `--allow-unmeasured` is passed.

Exit codes: 0 ok, 1 error, 2 usage, 3 auth, 10 refused (not billed), 11 content policy,
12 credits, 13 indeterminate (maybe billed), 14 Flow changed its reply shape, 15 Chrome missing.

## Files

- data: `$GF_HOME`, else `~/.local/share/gf` (`profiles/<name>/chrome`, the cookie snapshot
  `profiles/<name>/session.json` with mode 0600, `incidents/` with redacted unexpected replies);
- configuration: `~/.config/gf/config.yaml` (`outputDir`, `chromePath`, `proxy`, `httpTimeoutSecs`,
  `pollIntervalSecs`, `navigationTimeoutSecs`), overridden by `GF_CONFIG_*` variables. `proxy`
  (`http://127.0.0.1:7890`) is used by both Chrome and the HTTP client; unset, both connect directly
  and Chrome ignores the system proxy.

## Development

```bash
make check       # build, test, clippy -D warnings, fmt check
make test-live   # starts the local Chrome (no Google account involved)
make audit       # cargo audit + cargo deny
```

An independent project, not affiliated with Google. It works on your own signed-in Flow session, so
Google's terms apply to your account.
