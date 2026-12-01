---
name: gf-film
description: Use when the user wants to make a short film, scripted scene, dialogue piece, explainer or multi-shot video with gf and Google Flow credits, or asks you to write, lint, plan, run, review or fix a film.yaml manifest. Covers the requirements interview, consistent cast/set/prop plates, camera angles, prompt rules, dialogue budgets, the cheap-draft-then-final execution rhythm, exit codes, and the mandatory human review of the QA contact sheets. Not for a single throwaway clip with no continuity needs.
---

# gf-film

Core principle: **control is everything.** Lock the cast, the location, the props and the words before spending credits, then gate every clip on evidence. Images are free (daily quota only); only clips bill.

`gf film` turns one `film.yaml` into plates -> keyframes -> clips -> a cut. Every node is content-hashed, so re-running is incremental and an unchanged billed clip is never regenerated.

## 1. Requirements interview (ask or read from the brief, before writing YAML)

| Question | Why it matters |
|---|---|
| Deliverable and audience (rehearsal reference vs client cut)? | sets the QA bar |
| Total length, aspect (16:9 or 9:16), credit ceiling? | drives shot count, resolution, `--max-credits` |
| Does anyone speak on camera? Exact lines? | dialogue budget; voices drift between clips |
| Narration/music supplied externally (e.g. itts wav, mp3 bed)? | `audio.voiceover`, `audio.music`, `duck` |
| Captions: none, burned, or a supplied SRT? | `captions.burn`, `captions.file` |
| One location or several? How many angles each? | `sets[].angles` |
| Recurring people? How many in frame at once? | one on-camera cast member per shot is safest |
| A prop that must not change, or carries text? | needs a prop plate; text props invent text |
| Wardrobe per person (and any costume change)? | `wardrobe` string; a change is a second cast entry |
| 1080p needed (16:9 only)? | `output.upscale: true`, free |

Do not assume answers. If the script has more spoken words than the budget allows (section 6), tell the user and split the speech across shots; never silently shorten lines.

## 2. The consistency ladder (as gf implements it)

Each rung depends on the one above. Make each rung good before building the next.

1. **Cast plate** (`cast:<id>`): from `sheet` (text) or `image` (yours). It anchors the face.
2. **Set anchor plate** (`set:<id>`): the room, geometry only, no people.
3. **Angle plates** (`angle:<set>/<angle>`): each is made *from the anchor plate as a reference*, never an independent text-to-image. This is what keeps one room the same room across angles. Never work around it with extra standalone sets for the same room.
4. **Prop plates** (`prop:<id>`).
5. **Keyframe** (`key:<shot>`): image-to-image from the shot's cast plates + angle plate + prop plates, `candidates` of them; a human `pick`s one.
6. **Clip** (`clip:<shot>`): image-to-video from the picked keyframe.

Consequences you must act on:
- Identity and place reach a clip only by being baked into its keyframe. Fix a drifting face or room by fixing a plate or picking a better keyframe, not by rewriting the clip prompt.
- Plates are cheap; clips are not. Re-roll a weak plate with `--redo cast:chen`; never accept a weak plate to save effort. A bad plate poisons every shot that uses it, so retire it rather than fighting it in prose.
- A shared reference is the first suspect when a defect clusters in some shots and not others. Diff the references of failing vs passing shots before touching wording.
- Wardrobe: the plate locks a face, not clothes. The `wardrobe` string is injected verbatim into every shot; keep it plain, no print, no logo, no lettering ("plain dark-green wool cardigan, no print").
- A costume change is a separate cast entry (`chen_coat`) with the same `sheet` text byte-for-byte and a different `wardrobe`. Shots name the state they are in.

### Cast plates
- `sheet`: unchanging features only (build, hair, facial hair, glasses, eye colour, defining marks), plain background. No hats or props unless permanent. Include a gender word ("a man", "a woman"); without one the engine picks.
- No age words anywhere near a person (section 5). Describe the face, not a number of years.
- Prefer one on-camera cast member per shot. Two faces in one keyframe request is a risk (the predecessor tool saw HTTP 400 on two face-bearing references). If a shot needs two people, test that one shot first; carry the second in profile or turned away, and alternate which person is the focus.

### Set plates
- `anchor`: furniture and openings named left to right, light source, materials. No people.
- `geometry`: one fixed sentence, repeated verbatim by gf in every shot of the set. Name what is screen-left, screen-right, and the key light. Keep wording stable; editing it re-hashes every shot in the set.
- Provide an angle for every region that will be on screen. Anything the references do not cover is re-invented, and re-invented again when the camera moves (a shot into a display case needs a case-interior angle).
- Minimum useful set: `wide` plus the angle each close shot needs. A different lighting state is a different set, not a prompt tweak.
- Scope ids to the production; ids are `[a-z0-9_-]{1,32}`.

### Prop plates
- One plate per prop that is the focal object, is counted, or carries detail.
- The prop fills most of the frame, with a **scale anchor** in the sheet (a hand, a bench edge). Unanchored objects come back giant.
- A hand used as the scale anchor brings an arm and a sleeve with it. In a shot without cast, that stranger's sleeve appears in the clip and contradicts the wardrobe (measured: a knit sleeve under a navy-jacket character). Anchor scale with a surface ("standing on the counter"), or, when a hand must hold the prop, put the character in the shot so the wardrobe line governs the arm.
- A prop that changes state is two props (`watch_open`, `watch_closed`).
- Never make a prop carry words. Whatever carries text invents text. Prefer a prop that changes kind, not wording.
- Reference props only in the shots where they are on screen; extra references dilute the keyframe.
- Never stage a prop touching a surface it must leave; stage it an arm's length away. A card held flat against glass animates as attached and duplicates.
- End a beat by hiding a prop ("into the drawer, and the drawer closes"), never "disappears" (satisfied by duplication).

## 3. Camera angles and the 180-degree axis

- Name angles as a closed vocabulary: `wide`, `bench`, `window`, `door_reverse`, `over_shoulder`. Every shot's `set:` is `set/angle`. Recurring angles make cuts read as edits of one scene.
- Shot sizes: wide, medium, close-up, extreme close-up, over-the-shoulder. Plan a deliberate arc (wide -> medium -> close), not a random walk. Avoid three shots of identical size in a row.
- Declare the axis once, in `geometry`: who owns screen-left, who faces which way. Every shot keeps each person on the same side of frame. The camera never crosses the line between two people.
- A reverse angle is the highest-drift view. If you need one, make it a real angle plate (from the anchor) and keep the actors' screen sides mirrored consistently.
- One moment per clip. Roughly a second of written action stretched over eight seconds makes the engine invent material to fill the rest. Give the shot one clear beat and a duration that fits it, or shorten the shot.
- `camera`: say what the camera does and nothing else. A moving camera plus a lighting "journey" invents scale changes (section 5).

## 4. Prompt assembly

gf assembles the final prompt itself, in this fixed order:

`style -> set (anchor/angle + geometry) -> cast (+ wardrobe) -> props -> action -> camera -> dialogue -> avoid -> frameLock`

You write the fields; do not paste the whole stack into `action`. Write `action` as present-tense physical behavior of what is visible, in the order it happens.

## 5. Prompt do's and don'ts

**Film-format words (aspect/medium risk).** Never name a film stock, format or look that is a physical medium: "35mm", "16mm", "IMAX", "Super 8", "film grain", "anamorphic", "VHS". They draw sprocket-hole borders or letterbox bars. The word **"cinematic"** has also produced 72 px letterbox bars on its own, so keep it out of every field, including `look`. Describe optics and light instead: "shallow depth of field, warm tungsten key light".

**Frame lock.** Keep `style.frameLock: true` always. Put "border, letterbox bars, vignette, text, watermark" in `avoid`. A negative list alone is not sufficient; the positive frame-lock sentence is what holds. Bars get baked into plates and then into every shot that uses them, so inspect plates for bars before spending anything on clips.

**Age words.** Never write any age in or near a person: "young", "teenage", "child", "kid", "boy", "girl", "early 20s", "in his sixties", "elderly", "old man", "middle-aged". One age phrasing failed eight generations in a row; a role or relational noun ("the watchmaker", "the apprentice") passed instantly with everything else unchanged. Minors are refused outright; cast young roles as adults. A refusal here usually looks like a generic 400 ("simplify the prompt"), which is misleading: strip the age phrase first.

**Other rules**
- Negations that name an action do not suppress it ("no one touches the watch" invites the touch). State what *does* happen. `avoid` is for artifacts only (text, watermark, bars).
- Nothing in frame carries text: no signs, posters, labels, book spines, shirt prints. If a shot needs a readable sign, do not shoot it with this tool; add it as a caption.
- Light is a **state**, not a journey. "Lamp light falls on his hands" is safe; "the first sunlight strikes the top and travels slowly down its face" plus a rising camera made a background object grow to several times its size. For anything that must not change, say "holds exactly the same size, shape and position for the whole shot" and lock the camera.
- Keep the whole assembled prompt about 1,100-1,400 characters. Longer prompts have returned 400. `gf film plan` prints the assembled prompts; read them. Trim `look` and `action` first, not `geometry` or `wardrobe`.
- For music, prefer `audio.score` (Lyria 3.5 via the user's Gemini API key, about $0.08 a track, never Flow credits): one `style` line plus `cues` per shot where the music should turn; gf times them on the measured cut and caches the take. Use `output.hold` for an end card. Lyria follows timestamps loosely, so for exact hits hand-edit the kept original into `audio.music`. Ask before the first paid score.
- Veo-family clips and omni clips always carry generated sound; there is no silent mode and omitting sound from the prompt does not give silence. If a bed of invented room tone is unwanted, set `audio.clipAudio: false`.
- One key light, one named location, one beat per shot beats a rich description.

## 6. Dialogue budget

- At most **2.5 spoken words per second** of clip duration. Budget by shot: 6 s ~ 13 words, 8 s ~ 18, 10 s ~ 24. Lines start after a beat of action, so aim lower (about 2 words/s) for important lines.
- Over budget the delivery rushes and the last sentence is cut. **Never shorten the script to fit**; split the speech across shots (the words are the deliverable).
- At most two speakers per shot, with the order explicit in `dialogue`; three breaks sync.
- Flow's generated voices drift between shots; the same person will sound different in each clip. If voice continuity matters, keep on-camera speech to a few short lines, or use `audio.voiceover` (e.g. itts narration) over `clipAudio: false` and let shots be visual.
- Open dialogue shots on an action, not a held pose; a beat that opens on a still face starts speech late.
- `caption` text comes from the script, not from what the engine said, so the reader always sees the correct line.
- Keep each line short and plain. Spell numbers as words. Avoid non-English lines (unevaluated).

## 7. Execution rhythm: one shot, then two at a time

Always the same loop. Never launch the whole film at once; a template bug bills once per clip.

```bash
gf film init                    # starter film.yaml, if none yet
gf film lint film.yaml          # fix every error; read every warning
gf film plan film.yaml          # prompts, wire keys, exact credit cost; bills nothing
gf film run film.yaml           # --through keys: plates + keyframes (free), writes review.html
```

1. Open `review.html`. Judge plates first (cast, set, angles, props): bars, wrong room, wrong wardrobe, text. Fix a bad plate with `gf film run film.yaml --redo angle:shop/wide` before any shot depends on it.
2. Per shot, `gf film pick s01 2 film.yaml` chooses candidate 2 (1-based). Pick the keyframe with the right face, wardrobe, prop and screen side.
3. **Trial one shot** at draft quality (section 9):
   `gf film run film.yaml --through clips --yes --max-credits 10 --shots s01`
   (`--shots` limits spending to those shots; plates and keyframes are always kept current for every shot.)
   Watch the clip, run `gf qa` (section 8), fix the template or the keyframe, re-roll once or twice at most.
4. **Then advance two shots at a time** (`--shots s02,s03`), each time with a `--max-credits` that equals just those shots' cost from `plan`. Gate each pair before the next. To re-roll a finished clip, add `--redo clip:s02` to that run (a clip redo only works together with `--through clips --yes`; it is replaced only when its new submit is sent).
5. A second identical failure means the diagnosis is wrong: restage or delete the beat, do not rewrite the prompt a third time. Change one thing per re-roll.
6. When every draft clip passes, raise `defaults.resolution` to 720p (or set per shot), run the final pass pair by pair, then `gf film run film.yaml --through cut --yes --max-credits N` and `gf film cut film.yaml` if you only need to re-assemble.
7. `gf film status film.yaml` shows where every node stands. Redo by node name: `cast:chen`, `set:shop`, `angle:shop/wide`, `prop:watch`, `key:s01`, `clip:s01`.

Rules of the loop:
- Run paid commands in the foreground and wait; never detach a billed run and "check later".
- Editing `style`, `geometry`, `wardrobe` or defaults re-hashes every node that uses them and can re-bill the whole film. Settle those during the free keys stage. Edit one shot's `action` freely: only that shot changes.
- Keep shot ids stable (`s01`...); renaming or reordering is a rewrite.
- Never auto-retry into a refusal (exit 10/11). Repeating a blocked prompt raises the account's risk score.

## 8. Reading output and exit codes

Use `--json` for anything a script or you will act on, and branch on the **exit code first**, then the JSON. Do not parse human prose. Check the JSON shape once on a harmless command (`gf film status film.yaml --json`) before relying on field names.

| Exit | Meaning | What to do |
|---|---|---|
| 0 | ok (including a stop at the keyframe gate) | continue |
| 1 | error | read the message; fix the cause |
| 2 | usage, lint error, unpicked keyframes (when spending), unmeasured shape, needs `--yes`, or another gf command holds the film | stopping at the gate (the default `--through keys`) is exit 0, not this. Add `--yes` only after `plan` and the user's cost approval; an "unmeasured" shape means untested model/duration/resolution, so confirm with one trial |
| 3 | signed out | tell the user to sign in; do not loop |
| 4 | still running | run the same `gf film run` again: it only waits for submitted clips, it never resubmits them |
| 10 | refused as unusual activity, **not billed** | stop and wait 30-60 minutes before any more generations; do not retry in a loop. `gf dev writes` shows the day's attempts, refusal streak and mint timings: report that pattern to the user |
| 11 | content policy | check age words, text, people; change the prompt; never resend unchanged |
| 12 | credits cap or balance | stop; raise `--max-credits` only with the user's approval, or top up |
| 13 | **indeterminate, maybe billed** | **never resend.** Check `gf film status` and the user's Flow project for the clip first. gf will not resubmit it automatically either |
| 14 | Flow rejected the request shape, or its reply changed shape; not billed | stop and report it (a redacted copy is kept under gf's `incidents/`); do not loop |
| 15 | Chrome or ffmpeg missing, or the profile's Chrome is open elsewhere | install the tool or close the other Chrome; nothing was spent |
| 130 | interrupted | run `gf film status` and `gf ledger` before anything else |

After any interruption (exit 4, 13, 130, a crash), run `gf film status` before anything else: a run cut between submit and download may already have billed. A failed `gf film run --json` carries the run's `report` (clips submitted, credits charged) next to the error.

### QA: metrics are cheap, the human review is mandatory

```bash
gf qa film.film/clips/s01.mp4 --json            # one clip (film.yaml -> film.film/)
gf qa film.film/cut/<title-slug>.mp4 --json     # the cut (also checked automatically by --through cut)
```
Metrics: audio/video duration gap (must be within 0.1 s), loudness (mean below -40 dB is silent), black bars, black head/tail frames, motion. It also writes a **1 fps contact sheet**: cell k is second k, row-major. Metrics catch broken files. They cannot catch a clip whose individual frames are all fine but that is wrong across time, and such defects *raise* the motion score (a hallucinated object is motion). The highest-scoring take can be the broken one.

**For every clip, and again for the final cut, read the contact sheet in order and answer all seven, citing seconds ("object grows between s3 and s6"), never "looks off":**

1. **Scale drift**: anything grows or shrinks across cells while the camera is still.
2. **Objects appearing from nowhere** (or fragments that assemble, or things that dissolve).
3. **Identity swap**: a face that is one person early and another late.
4. **Wardrobe change**: garment, colour or prop that changes between cells.
5. **Axis jump**: a subject that crosses to the wrong side of frame mid-shot, or between adjacent shots on the cut sheet.
6. **Background morph**: windows, furniture or horizon rearranging behind held actors.
7. **Extra limbs or people**: a count that changes between cells.

A single frame does not pass a clip, and neither does a four-frame filmstrip: a defect has been accepted from both and caught only by watching. Open `review.html` and the cut itself. Do not accept a clip on impression, and tell the user which seconds you inspected.

Failure handling: `--redo clip:SHOT` (with `--through clips --yes`), change one thing, re-check. Beyond one re-roll, change the keyframe (`pick` another, or `--redo key:s03`), then the beat.

## 9. Cost discipline

- **Plan before run**: `gf film plan` prints the exact cost. Quote it to the user. Every billed run needs `--yes`, and every billed run gets `--max-credits`.
- **Draft at 360p with omni-1.2: 1 credit/s.** Final at 720p: 3 credits/s. A 40 s film is about 40 credits as a draft and 120 as a final. Keep the draft cheap and wrong-proof; spend 720p only on shots that already passed the full human review.
- `veo-lite` is 8 s at 720p for 10 credits (5 on the top tier), no 360p; use it only when the user wants that look. Its 4 s and 6 s variants exist only on the top tier and were never measured (`--allow-unmeasured`).
- omni-1.2 takes 3-15 s per shot. Prefer shorter shots: cost scales with seconds, and short shots invent less.
- `candidates: 2` costs no credits (daily image quota only); raise to 3-4 on hero shots, drop to 1 once plates are settled.
- Do not change `defaults.resolution` back and forth mid-pair; it re-hashes clips.
- `output.upscale: true` gives free 1080p of every clip before the cut (16:9 only). Use it for finals.
- Exit 12 or hitting the cap means stop and ask; do not raise the cap yourself.

## 10. Worked example

A six-shot, 40 s film. It obeys the rules: one cast member per shot, fixed screen sides (Chen screen-left at the bench, window screen-right), geometry stated once, no film-format or age words, no text in frame, prop fills its sheet with a hand for scale, dialogue under 2 words/s, frame lock on, draft resolution first.

```yaml
schema: 1
title: "The Watchmaker"
output:
  aspect: "16:9"
  upscale: false
defaults:
  model: omni-1.2
  resolution: 360p            # draft; set to 720p for the final pass
  duration: 6
  candidates: 2
style:
  look: "warm tungsten interior, shallow depth of field, soft rain light"
  palette: "amber, teal shadows"
  avoid: "text, watermark, letterbox bars, border, vignette"
  frameLock: true
cast:
  - id: chen
    sheet: "a lean man with a short silver beard, round wire glasses, deep-set eyes, plain background"
    wardrobe: "plain dark-green wool cardigan, no print"
sets:
  - id: shop
    anchor: "a tiny watch repair shop at night, workbench on the left, rain-streaked window on the right, wooden drawer under the bench, single desk lamp"
    geometry: "workbench screen-left, window screen-right, single desk lamp as the only key light, Chen sits screen-left facing right"
    angles:
      wide: "wide view from the door, whole room visible"
      bench: "close view over the workbench surface, lamp above, drawer visible below the bench"
      window: "close view of the rain-streaked window, bench edge at frame left"
props:
  - id: watch
    sheet: "a brass pocket watch with a plain blank dial, open, filling the frame, resting in a human palm for scale"
shots:
  - id: s01
    set: shop/wide
    cast: [chen]
    action: "Chen sits at the bench, bent over his work, lamp light on his hands, rain runs down the window"
    camera: "locked-off, very slow push-in"
    caption: "Shanghai, 1987"
    duration: 8
  - id: s02
    set: shop/bench
    cast: [chen]
    props: [watch]
    action: "Chen's hands turn the open watch under the lamp, a tiny screwdriver tightens one screw"
    camera: "locked-off"
    duration: 6
  - id: s03
    set: shop/window
    action: "Rain runs down the glass, the lamp reflection holds steady in the window"
    camera: "locked-off"
    duration: 6
  - id: s04
    set: shop/wide
    cast: [chen]
    props: [watch]
    action: "Chen lifts the watch to his ear and listens, then looks up toward the window on the right"
    camera: "locked-off"
    dialogue:
      - { who: chen, line: "Almost there." }
    duration: 8
  - id: s05
    set: shop/bench
    cast: [chen]
    props: [watch]
    action: "Chen closes the watch lid with a thumb, holds it a moment, then lays it in the open drawer"
    camera: "locked-off"
    dialogue:
      - { who: chen, line: "There. Now it keeps time." }
    duration: 6
  - id: s06
    set: shop/wide
    cast: [chen]
    action: "Chen closes the drawer, switches off the lamp, and sits in the window light, rain on the glass"
    camera: "locked-off, very slow push-in"
    caption: "He never sold it."
    duration: 6
audio:
  clipAudio: true
  music: assets/bed.mp3
  musicVolume: 0.3
  duck: true
captions:
  burn: true
```

Why it works: s03 has no cast, so the room is shown without a second face; the watch appears only in shots where it is on screen; s05 ends by putting the watch in a drawer and closing it, not by making it vanish; the dialogue is 2 and 5 words in 8 s and 6 s; `wardrobe` has no print; every shot keeps Chen screen-left, so no axis crossing; shot sizes run wide, close, detail, wide, close, wide.

Run order for it:

```bash
gf film lint film.yaml && gf film plan film.yaml        # draft cost ~40 credits at 360p
gf film run film.yaml                                   # free keys, review.html
gf film pick s01 1 film.yaml                            # ...pick each shot
gf film run film.yaml --through clips --yes --max-credits 10 --shots s01   # trial
gf qa film.film/clips/s01.mp4 --json                   # then read the contact sheet by eye
# then s02+s03, s04+s05, s06 -- each pair gated; then set resolution: 720p
gf film run film.yaml --through cut --yes --max-credits 130
gf qa film.film/cut/the-watchmaker.mp4 --json                        # final timeline review of the cut
```

## Red flags: stop and re-plan

- Writing clips before plates have been viewed in `review.html`.
- Any age word, film format, or "cinematic" anywhere in the YAML.
- Any sign, poster, label or garment print in a shot.
- A shot with two faces and no one-shot test.
- A reverse angle that is not a plate chained from the anchor, or a person who changes screen side between adjacent shots.
- A line over 2.5 words/s, or a line shortened "to fit".
- Launching all clips at once, or a billed run without `--max-credits`.
- Resending after exit 13.
- Accepting a clip or the cut on metrics alone, or off a single frame.
- Editing `style`/`geometry`/`wardrobe` after clips are paid for without checking `plan` first.
