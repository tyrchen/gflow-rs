# gf

Make videos with your Google Flow credits from the terminal: a single Rust binary that drives
[Google Flow](https://flow.google.com) with your own Google account.

gf talks to Flow's `batchexecute` RPCs over plain HTTPS. The only thing it needs a browser for is
the single-use reCAPTCHA Enterprise token every generation carries, which only Google's own script
on a real Flow page can mint: gf starts your installed Google Chrome headless for that, through a
minimal DevTools client. No Python, Node or Playwright.

## Install

```bash
cargo install gflow-rs  # installs the gf binary (from a checkout: make install)
gf auth login         # a Chrome window opens: sign in, wait for Flow to load, then quit that Chrome
gf credits            # balance and pricing tier
```

Requirements:
- Google Chrome or Chromium. gf finds it in the usual places; otherwise set `chromePath` in the
  configuration or `GF_CHROME`.
- ffmpeg and ffprobe 5.0+ for `film cut` and `qa` (`ffmpegPath`, `ffprobePath`).
- On Linux, Chrome's sandbox needs unprivileged user namespaces, or your distribution's
  chrome-sandbox package. gf explains it when Chrome cannot start.

## Commands

| Command | What it does | Spends |
|---|---|---|
| `gf auth login\|status\|list\|use\|logout` | Sign in once in a Chrome window; one profile per Google account | nothing |
| `gf credits` | Balance and pricing tier | nothing |
| `gf models` | Flow's live model catalog, with retirement dates | nothing |
| `gf project list\|create\|rename\|rm` | Projects (no browser needed) | nothing |
| `gf upload FILE` | Upload an image, print its media id | nothing |
| `gf image gen PROMPT [--ref …]` | 1–4 images, from up to three reference images | daily image quota |
| `gf video gen PROMPT [--frame FILE\|MEDIA_ID]` | Text- or image-to-video, priced from the live catalog before sending | **credits** |
| `gf video status\|wait\|download ID` | Follow and fetch a generation | nothing |
| `gf video upscale WORKFLOW_ID` | 1080p export | 0 credits |
| `gf film init\|lint\|plan\|run\|pick\|cut\|status` | A film from a YAML manifest: plates → keyframes → your pick → clips → cut | images free; **clips spend credits** |
| `gf qa PATH` | Objective checks of a clip or cut, plus a 1 fps contact sheet to review by eye | nothing |
| `gf ledger` | Every billable request and what it actually cost | nothing |
| `gf dev capture\|read\|mint-probe` | Measurement tools for Flow's wire protocol | — |

`gf <command> --help` shows examples.

Video models:
- `omni-1.2` (Omni 1.2 Flash): 3–15 s; 720p at 3 credits/s, 360p drafts at 1 credit/s.
- `veo-lite` (Veo 3.1 Lite): 8 s at 720p; 10 credits, 5 on the top tier.

`gf video gen … --dry-run` prints the exact price for your account.

## Make a film

```bash
mkdir night-shift && cd night-shift
gf film init                       # a starter film.yaml: cast, sets with angles, props, shots
gf film lint && gf film plan       # check it; see every prompt and the exact credit cost
gf film run                        # plates + keyframe candidates (no credits), then review.html
gf film pick s01 2                 # choose a keyframe per shot (review.html shows them)
gf film run --through clips --yes --max-credits 10 --shots s01    # one paid trial clip
gf film run --through cut --yes --max-credits 40                  # the rest, the cut, its QA
```

Everything a film makes lives next to its manifest, in `<manifest name>.film/` (`film.film/` for
`film.yaml`): `state.json`, `plates/`, `keys/`, `clips/`, `cut/`, `qa/` and `review.html`.

Re-running is safe:
- Every node is content-hashed, so a re-run redoes only what changed.
- A paid clip whose inputs did not change is never made again.
- A clip whose submit may have been billed is never resent on its own: only
  `--redo clip:SHOT` with `--through clips --yes` sends it again.
- One command at a time works on a film.

See [docs/film.md](docs/film.md) for the pipeline. See
[skills/gf-film/SKILL.md](skills/gf-film/SKILL.md) for how to write a film that comes out well:
consistency, camera axis, prompt pitfalls, dialogue budget, QA.

## Safety rules

- A token-bearing write is sent **once**. Only Flow's explicit "unusual activity" refusal, with no
  generation record and no payload, proves nothing was billed; that one is retried once, from a
  fresh browser. Anything else after the send exits 13 (`charged: maybe`) and is never resent.
- Every video is priced from Flow's own catalog for the account's tier before it is sent. It is
  refused above `--max-credits` (default `maxCredits`, 50) or above the balance.
- Every billable request is written to the ledger **before** it is sent. The ledger then records
  its outcome and what it cost. Flow takes the credits when it accepts a request, so the charge is
  the balance difference across the acceptance (`gf ledger`).
- Request shapes never measured on the live service are refused unless `--allow-unmeasured` is
  passed.
- Ctrl-C (or SIGTERM) stops gf and its Chrome cleanly (exit 130); `gf ledger` shows whether a
  billable request was in flight.

## Refusals

Flow refuses a generation as "unusual activity" (exit 10, never billed) when Google's reCAPTCHA
Enterprise scores the request too low. Flow never says why. The score depends on the account's
recent volume, the pace of requests, the browser and the network. gf logs every token-bearing
attempt, so the pattern can be read afterwards:

```bash
gf dev writes              # last 24 h: attempts, refusals, refusal streak, mint timings
gf dev writes --hours 2 --json
```

Read it like this:

- Many attempts in the last hours, then refusals in a row: volume. Stop for 30-60 minutes (or
  until tomorrow) and spread the work out.
- A refusal on the first attempt after a quiet period: not volume. Compare a headed run
  (`gf dev mint-probe --runs 3 --headed`) with a headless one, and check the proxy or network.
- Refusals only on a reused page (`page` column `reuse`) or after a long `idle s`: the page
  went stale; gf already re-opens it after 10 idle minutes and after any refusal.

What gf already does about it:

- a freshly opened Flow page dwells `mintWarmupSecs` (4) before its first token: a token minted
  one second after Chrome started was refused while later ones passed;
- the one retry after a refusal waits `refusalRetrySecs` (30) and uses a fresh browser: a
  back-to-back retry was refused too, one 36 s later passed;
- the first generation of a command warns when Flow refused something in the last hour, or when the
  last 24 h already hold about 90 token-bearing requests.

Never retry a refusal in a loop: each refused attempt lowers the account's score further.

## Scripting

Every command takes `--json` and prints one document on stdout:
- on success: `{"status":"ok", …}`;
- on failure: `{"status":"fail","error":{class, message, charged, nextAction, exitCode, …}}`,
  where `charged` is `yes`, `no` or `maybe`. The error carries `recordId` and `project` when
  there is a generation to follow. A failed `film run` also carries the run's `report`, so the
  credits it spent are never hidden.

Branch on the exit code:

| Code | Meaning |
|---|---|
| 0 | ok |
| 1 | error |
| 2 | usage: bad input, a lint error, unpicked keyframes, or `--yes` missing |
| 3 | signed out |
| 4 | accepted and still rendering |
| 10 | refused as unusual activity (not billed); see [Refusals](#refusals) |
| 11 | content policy (not billed) |
| 12 | credits (cap or balance) |
| 13 | indeterminate (maybe billed; never resend) |
| 14 | Flow rejected the request shape, or changed its reply shape (not billed) |
| 15 | Chrome or ffmpeg missing, or the profile is in use |
| 130 | interrupted |

## Files

- **Data:** `$GF_HOME`, else `$XDG_DATA_HOME/gf`, else `~/.local/share/gf`. It holds:
  - `profiles/<name>/chrome`, the profile's Chrome directory (Chrome's own log is
    `gf-chrome.log` there);
  - `profiles/<name>/session.json`, the cookie snapshot, with mode 0600;
  - `ledger.jsonl`, the credit ledger;
  - `writes.jsonl`, every token-bearing write attempt with its outcome and how its token was
    minted (no token, prompt or cookie);
  - `incidents/`, redacted copies of unexpected replies.
- **Configuration:** `$XDG_CONFIG_HOME/gf/config.yaml`, else `~/.config/gf/config.yaml`.
  - Keys: `outputDir`, `chromePath`, `ffmpegPath`, `ffprobePath`, `proxy`, `maxCredits`,
    `videoTimeoutSecs`, `httpTimeoutSecs`, `pollIntervalSecs`, `navigationTimeoutSecs`,
    `mintWarmupSecs`, `refusalRetrySecs`, `geminiApiKeyFile`.
  - Each key can be overridden by a `GF_CONFIG_*` variable (`GF_CONFIG_MAX_CREDITS=100`).
  - `proxy` (`http://127.0.0.1:7890`) is used by both Chrome and the HTTP client. Unset, both
    connect directly, and Chrome ignores the system proxy.
- **Profiles:** `--profile NAME` or `GF_PROFILE` picks one; otherwise the default (`gf auth use`), or
  the only one there is.

## Development

```bash
make check        # build, test, clippy -D warnings, fmt check
make test-live    # starts the local Chrome (no Google account involved)
make test-linux   # the tests and the Chrome smoke test on Debian + Chromium, in Docker
make audit        # cargo audit + cargo deny
```

Design notes: RFC-50 (Clade). What was measured on the live service:
[docs/live-measurement.md](docs/live-measurement.md).

An independent project, not affiliated with Google. It works on your own signed-in Flow session, so
Google's terms apply to your account.
