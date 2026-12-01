# gf

Make videos with your Google Flow credits from the terminal: a single Rust binary that drives
[Google Flow](https://flow.google.com) with your own Google account.

gf talks to Flow's `batchexecute` RPCs over plain HTTPS. The only thing it needs a browser for is
the single-use reCAPTCHA Enterprise token every generation carries, which only Google's own script
on a real Flow page can mint: gf starts your installed Google Chrome headless for that, through a
minimal DevTools client. No Python, Node or Playwright.

Design: RFC-50 in Clade (`clade read RFC-50`).

## Status

M0 (protocol) and M1/M2 (reads, billable primitives, credit safety) are in place and live-tested:

| Command | What it does | Spends |
|---|---|---|
| `gf auth login\|status\|list\|use\|logout` | Sign in once in a Chrome window; profiles per Google account | nothing |
| `gf credits` | Balance and pricing tier | nothing |
| `gf models` | Flow's live model catalog, with retirement dates | nothing |
| `gf project list\|create\|rename\|rm` | Projects (no browser needed) | nothing |
| `gf upload FILE` | Upload an image, print its media id | nothing |
| `gf image gen PROMPT [--ref …]` | 1–4 images, from up to two reference images | daily image quota |
| `gf video gen PROMPT [--frame FILE\|MEDIA_ID]` | Text- or image-to-video, priced from the live catalog before sending | **credits** |
| `gf video status\|wait\|download ID` | Follow and fetch a generation | nothing |
| `gf video upscale WORKFLOW_ID` | 1080p export | 0 credits |
| `gf ledger` | Every billable request and what it actually cost | nothing |
| `gf dev capture\|read\|mint-probe` | Measurement tools | — |

Video models: `omni-1.2` (Omni 1.2 Flash, 3–15 s; 720p at 3 credits/s, 360p drafts at 1 credit/s) and
`veo-lite` (Veo 3.1 Lite, 4/6/8 s at 720p; 10 credits, 5 on the top tier). `gf video gen … --dry-run`
prints the exact price for your account. The `film` pipeline (storyboard → keyframes → clips → cut)
is the next milestone; see [docs/live-measurement.md](docs/live-measurement.md) for what was
measured.

## Install

```bash
make install          # cargo install --path apps/cli --locked
gf auth login         # sign in, wait for Flow to load, then quit that Chrome
gf credits
gf image gen "a hot air balloon over Tokyo at sunrise" -a 16:9 -n 2
gf video gen "slow push-in on the balloon at sunrise" --frame gf-out/images/<id>.jpg -d 6 -r 360p --dry-run
```

Requires Google Chrome (set `chromePath` in `~/.config/gf/config.yaml` or `GF_CHROME` if it is not
in the usual place).

## Safety rules

- A token-bearing write is sent **once**. Only Flow's explicit "unusual activity" refusal with no
  generation record proves nothing was billed; that one is retried once, from a fresh browser.
  Anything else after the send exits 13 (`charged: maybe`) and is never resent.
- Every video is priced from Flow's own catalog for the account's tier before it is sent, and
  refused above `--max-credits` (default `maxCredits`, 50) or the balance.
- Every billable request is written to the ledger **before** it is sent, then with its outcome and
  the balance difference it actually caused (`gf ledger`).
- Every error in `--json` mode carries `class`, `charged` and `nextAction`.
- Request shapes that were never measured on the live service are refused unless
  `--allow-unmeasured` is passed.

Exit codes: 0 ok, 1 error, 2 usage, 3 auth, 4 accepted and still rendering, 10 refused (not billed),
11 content policy, 12 credits (cap or balance), 13 indeterminate (maybe billed), 14 Flow rejected the
request shape or changed its reply shape (not billed), 15 Chrome missing.

## Files

- data: `$GF_HOME`, else `~/.local/share/gf` (`profiles/<name>/chrome`, the cookie snapshot
  `profiles/<name>/session.json` with mode 0600, the credit ledger `ledger.jsonl`, `incidents/` with redacted unexpected replies);
- configuration: `~/.config/gf/config.yaml` (`outputDir`, `chromePath`, `proxy`, `maxCredits`,
  `videoTimeoutSecs`, `httpTimeoutSecs`, `pollIntervalSecs`, `navigationTimeoutSecs`), overridden by `GF_CONFIG_*` variables. `proxy`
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
