# Dictation: speak to Claude

Status: draft, 2026-12-26, for the user to check. The user wants to speak to Claude, as in the desktop app, and decided: "we can skip Amazon Transcribe … We should just use faster whisper". So there is **one engine, in a container of the installation's own**. All other decisions are **(mine)**.
*Read* means read in official documentation, with a link, on this day. *Measured* means run on this day in containers of our own, with 4 processors and with speech made by a program (`espeak-ng`): that says much about time and memory, and less about how well it hears people. *Assumed* means neither; [section 11](#11-what-was-not-tried) lists that.

Needs the writing box (`2026-12-26-web-writing-box-design.md`).

## In short

1. The writing box gets a button **Dictate**. Press it and speak, press again: the text lands in the box, where the cursor is. **It is never sent by itself.**
2. The text is made by **faster-whisper**, in the container that the desktop app uses too (`stt-container/`). No sound leaves the installation. There is no key and no bill.
3. The operator adds that container with one more compose file and chooses the model there. Without it there is no button.
4. The browser records up to 2 minutes and sends it when the person has stopped. The service passes it on and keeps nothing.
5. **Nobody can use it until an admin has allowed it**, for everybody or for a group (decided by the user, 2026-12-26).

## 1. How it is today

The desktop app records with an `AudioWorklet`, sends WAV with 16 kHz to the local container, and types the text into the terminal without Enter. The web service has nothing of this, and no page says anything about the microphone.

Claude Code's own dictation, `/voice`, takes the microphone of the machine that it runs on. That is the system, which has none.

## 2. The engine

**faster-whisper is the right project and still has its name.** *Read*: [`SYSTRAN/faster-whisper`](https://github.com/SYSTRAN/faster-whisper) is not archived, its last change is of 2026-12-21, and nothing names a successor. Its last release is [1.2.1](https://pypi.org/project/faster-whisper/), of October 2025; the engine below it, [CTranslate2](https://github.com/OpenNMT/CTranslate2), had one two days ago (4.9.5). *Measured*: our image of 7 weeks ago has faster-whisper 1.2.1, the newest, and CTranslate2 4.8.5. The `Dockerfile` names no versions, so what is in it depends on the build's cache. That changes ([section 6](#6-what-changes-in-the-container)).

What there is beside it: [whisper.cpp](https://github.com/ggml-org/whisper.cpp) is maintained too, and by faster-whisper's own figures slower on a processor with `int8`. It would be a second image for no gain.

**The model, measured** with `int8`:

| Model | Memory at most | 11 s of speech | 119 s of speech | On disk | English | German |
|---|---|---|---|---|---|---|
| base | 0.6 GB | 0.6 s | 18 s | 0.15 GB | small errors | **not usable** |
| small | 1.4 GB | 1.5 s | 54 s | 0.5 GB | right; writes `runAllTests` | two errors in two sentences |
| turbo (`large-v3-turbo`) | 1.7 GB | 5.7 s | 64 s | 1.6 GB | right | right |

All three know [about 99 languages](https://huggingface.co/openai/whisper-large-v3-turbo) and find out themselves which one is spoken.

**Recommended: `small`. For other languages than English, `turbo`** if 5 s of waiting are bearable; it needs little more memory. `tiny` and `base` are not recommended.

**Who chooses the model: the operator, in the compose file (mine).** It is loaded when the container starts, and the service cannot start containers. The page for admins shows which one runs.

**With a graphics card:** *read*: it needs [NVIDIA's CUDA 12 libraries](https://github.com/SYSTRAN/faster-whisper#gpu), and a large model then takes about 3 GB of its memory and a tenth of the time of speech or less. Our image has no such libraries and says `device="cpu"`. It would be a second, much larger image. **Left out**, since a sentence takes 1.5 s without. It can be added later without a change in the service.

**Silence is dangerous, measured.** Whisper invents words for it: "You", "Thank you.", or a row of odd letters, and `small` needed **32 s** for 8 s of nothing. With faster-whisper's own `vad_filter` it is an empty text after 0.7 s. So the service asks for that, and the page does not send what is silent.

## 3. Recording

**An `AudioWorklet`, not `MediaRecorder` (mine).** *Read*: Safari's `MediaRecorder` makes [MP4 with AAC](https://webkit.org/blog/11353/mediarecorder-api/), Chromium and Firefox WebM or Ogg with Opus. The length would only be known after decoding. An `AudioWorklet` is in [all browsers since 2021](https://developer.mozilla.org/en-US/docs/Web/API/AudioWorklet) and gives samples: the same everywhere, and their number is the length.

- `getUserMedia({audio: {channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true}})`, only after a press. The microphone is let go as soon as the recording ends.
- The `AudioContext` has the browser's own rate. Asking for 16 kHz fails in Firefox, which [refuses a microphone with another rate](https://bugzilla.mozilla.org/show_bug.cgi?id=1674892) (being changed). Afterwards an `OfflineAudioContext` makes 16 kHz, one channel, 16 bits: 32,000 bytes for each second.
- At most **120 seconds**. From 110 on the page says so; at 120 it stops, and what was said is used. Less than 0.5 s, or silence, is not sent.
- If the tab gets hidden, the recording goes on **as long as samples come**. If the microphone is taken away (a call on a phone), it stops, and what was said is used. On phones an app in the background can lose the microphone without a word (*read* in reports of WebKit, not tried), so `ended`, `mute` and two seconds without samples all end it.
- **Each press on Dictate is an attempt with a number.** The browser's question about the microphone can stay open while the person presses again, leaves the terminal or signs out. A microphone that arrives for an attempt that is over is let go at once, before anything else is done with it.
- If sending fails, the recording stays in the tab: **Try again** and **Discard**.
- Browsers give a microphone only to [pages with HTTPS](https://developer.mozilla.org/en-US/docs/Web/API/MediaDevices/getUserMedia), or on `localhost`.

**Permission.** From now on all pages say `Permissions-Policy: microphone=()`, and `/terminal` says `microphone=(self)`; camera and location are `()` everywhere. Not every browser knows the header; it only adds a wall. `Content-Security-Policy` stays: the worklet is a script of this origin.

## 4. Through the service

`POST /api/voice/transcriptions` has the bare samples as its body. The service makes the WAV header itself, so the container gets no file that a browser made. The length is known before anything is passed on.

**The recording is passed on and not collected.** Today a body is read as a whole, at most 1 MiB for each user. Two minutes are 3.8 MB, and `memory.rs` has less than 1 MiB left of 2 GiB. So this route is the first whose body is a stream, about 64 KiB at a time.

**Work ends when nobody waits for it any more.** *Measured* with the container as it is: four recordings of 110 s, each given up after half a second, were all worked through, and a recording of 3 s after them took 84 s. So one person who starts and leaves would hold up everybody, within all limits. The container therefore looks whether its caller is still there before it begins, and again before each half minute of sound, also where nothing is said and no segment of the text comes. The service closes the connection as soon as the browser is gone or the 115 s are over.

**What several people at once meet, measured:** the container works on one recording at a time, since each takes all processors. Four sentences of 11 s at the same time took 1.7, 3.3, 4.9 and 6.6 s. That is what a queue has to be, and it is short because dictated sentences are.

| Limit | |
|---|---|
| for each recording | 0.5 to 120 s; 3,840,000 bytes |
| for each person | 1 at a time, 20 in a minute |
| for all | 4 at the container, of which it works on one; 8 more wait up to 30 s |
| from the press to the text | 115 s; a request may take 2 minutes here |
| text | 32 KiB |

These protect the machine. **There are no minutes for a month and no table of use (mine):** nothing is billed. Two people who speak for 2 minutes each at the same time come close to 115 s with `small`; a third may read "Others are dictating", with the recording still there. With `turbo` one such recording takes 64 s, so already the second of two can read that. All times here are for 4 processors: with 2, about double (*assumed*). The README says so.

**When the answer begins.** A refusal (403, 409, 413, 429, "busy") is known before 3.8 MB have arrived. If the service answered and closed then, the connection could be reset and the browser would only say "network error" (*assumed*; it is tried with Chromium). So a **bounded rest is read and thrown away** before each refusal: at most 3,840,000 bytes and 10 s, for at most 4 at a time. Whoever is beyond that gets the answer without it. Otherwise the answer begins after the last byte of the recording. Proxies often end an answer that is silent for a minute, so it then has a blank every 15 s, and ends with the JSON, which also says if it failed.

**Memory:** 4 streams are about 5 MiB with the reserve. With web ports that fits into 2304 MiB, but leaves 3 of them. **The limit in the example file is therefore 2560 MiB now.** It is a ceiling, not what the service takes. Without ports and dictation `2g` stays enough.

**Nothing is kept:** no sound and no text in the database, a file or a log, neither when it works nor when it fails. The container has each recording only in memory (`/tmp` is that too).

## 5. In the box

- **Dictate** toggles. While it records: "Stop", the time, and a level bar, so that one sees whether something is heard. A `role="status"` says "Recording" and "Writing down…", not the seconds.
- The key is **Ctrl+Shift+.** in the field and from the terminal, where it opens the box and begins. It was Ctrl+. in the field until December 2026, but on Linux Firefox 150 opens the emoji chooser of GTK with that in every text field, before the page is asked. Esc while recording throws it away, and does not go to the terminal.
- The text goes where the cursor was when the person **stopped**, or takes the place of what was marked then. A blank is put before it if one is missing. Ctrl+Z takes it out where the browser can (`document.execCommand("insertText")`, else `setRangeText`).
- The field can be written in meanwhile. The text belongs to the box in which recording began. Leaving that terminal asks first, since a recording counts as a draft.
- **It never presses Send, and no word that is spoken is a command.** "Send" and "Enter" are written down as words.
- What `clean` of the writing box takes out is taken out here too.
- Language: a choice next to the button, remembered for the person: "As spoken", or one of Whisper's list, first the browser's. Naming it helps with short sentences.

## 6. What changes in the container

The desktop app uses the same image, starts it itself with `WHISPER_MODEL`, and sends `file` and `language`. **For it nothing may change**: path, fields, answer, port, the place of the models, `tiny` as the model if none is named, no VAD.

| Change | Why | The desktop app |
|---|---|---|
| the work ends if its caller is gone: looked at before it begins and before each half minute of sound | section 4 | never leaves early; if it is closed, nobody wants its text |
| the work is done in a thread, one at a time | *measured*: `/health` took 5.6 s while it worked, now 2 ms. Docker would call a busy container unhealthy | still gets one answer after the other |
| a field `vad`, off if it is not there | silence, section 2 | does not send it |
| `/health` also says the model | the page for admins | reads only the status, if at all |
| `faster-whisper` and `ctranslate2` with versions | the same image from the same source | – |

All but the first were tried with a changed copy of `server.py`, also with everything taken from the container that it does not need (next section). An image from before has no `vad` and ignores the field; the service works with it, and the page for admins says that it is old.

**What the desktop app does notice, once:** `server.py` and the `Dockerfile` are compiled into it, and their hash names an image that somebody built on their own computer. Whoever did that has to build again after the update of the app. Whoever pulls the image has nothing to do. The release says so.

## 7. What the operator has to do

**Changed after the review; `web/compose.voice.example.yml` and the README are right, the listing below is the first design:** the model is put into the image when it is built (`MODEL_INSIDE`), there is no volume, `voice` is `internal: true`, and the container gets one processor (`TCW_DICTATION_CPUS`) with a low share. onnxruntime told Microsoft that it was used: that is off, and a test of the container looks. Requests with `vad` have one try for each piece, a limit of 120 s, and what repeats itself is marked in the answer (`doubtful`), never left out: the page puts all of it into the box and says that some of it may be noise, and something missing.

Copy `web/compose.voice.example.yml` to `compose.voice.yml` and name it in `COMPOSE_FILE`, as with the one for TLS:

```yaml
services:
  web:
    networks: [default, voice]
    environment:
      TCW_DICTATION_URL: http://stt:9876

  stt:
    # Newer versions come with this file: see "To update" in README.md.
    image: ghcr.io/shadowdao/triple-c-stt:latest@sha256:…
    restart: unless-stopped
    environment:
      WHISPER_MODEL: ${TCW_WHISPER_MODEL:-small}
    networks: [voice]
    # No ports: whoever reaches it can use it.
    read_only: true
    tmpfs: ["/tmp:size=64m"]
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
    mem_limit: 2g          # 3g for turbo
    cpus: 4
    volumes: ["stt-models:/root/.cache/huggingface"]
    healthcheck:
      test: ["CMD", "python", "-c", "import urllib.request as u; u.urlopen('http://127.0.0.1:9876/health', timeout=5)"]
      interval: 30s
      timeout: 10s
      start_period: 15m    # the first start fetches the model
    logging: {driver: json-file, options: {max-size: "10m", max-file: "5"}}

networks:
  voice:
volumes:
  stt-models:
```

- **Who reaches the container:** the service, and the machine that Docker runs on (*measured*: by the container's address, also without a published port). No other machine and no other network of containers.
- **The digest comes later than the code.** It is known only when an image with these changes was published, which is after they are on `main`. So the changes of the container are a pull request of their own, before the one that has this file.
- **The database is not on the network `voice`.** *Measured*: it starts and works with `read_only`, without capabilities, and in 2 GB with `small`.
- **The first start fetches the model from Hugging Face.** After that it needs no way out: *measured*, 3 s to start in a network without one. Whoever wants that writes `internal: true` at `voice` then.
- The service does not wait for it (`depends_on` is left out): terminals must not depend on dictation.
- **Updates:** as with the image for TLS, the digest is in the example file, and a new version of the web service brings a new one. `:latest` moves with each release of Triple-C.
- It can stand on another machine. Then the way there is unencrypted, and it has no password: a firewall has to let only this service through. `http` is accepted only for private addresses, by the rule for backends. No redirects, no proxy, bounded answers.

## 8. Who may use it

`/admin` gets a part **Voice**: whether the container answers and with which model, and the rules.

- **For everybody: allowed or off.** Off at first (the user): an admin switches it on.
- **For a group** another rule, in both directions, so it can be tried with one group. With several groups that have a rule, **off wins** (mine): a rule that forbids must not be passed by another group.

It is asked anew for each recording. Changes are in the activity log; dictating is not. A person chooses only the language. There is nothing else to set.

## 9. Errors in words

| What | What the person reads |
|---|---|
| the browser refuses | "This browser does not let the page use the microphone. Allow it in the browser's settings for this address." |
| there is none | "No microphone was found." |
| another program has it | "The microphone cannot be used. Is another program using it?" |
| silence, too short, or no words | "Nothing was heard." |
| Whisper marks a part as repeated | "Written down. Read it before you send it. Some of it may be noise, and something may be missing." |
| switched off meanwhile | "Dictation was switched off by an admin." |
| too many wait | "Others are dictating. Try again in a moment. Your recording is still here." |
| too slow | "It took too long to write this down. Try again, or say less at once. Your recording is still here." |
| the container does not answer | "Dictation does not answer. Your recording is still here." |

## 10. As built

What is otherwise than above, from the first pull request on:

- **Off at first**: see section 8.
- "Others are dictating" is a refusal (503) while nobody has a place. After the recording has arrived the JSON says only `slow` or `gone`.
- The example file builds the container from `stt-container/`, until an image with these changes is published. It sets `WHISPER_PINNED`: only the models of this version, by their revision, with the hash of each file compared.
- `GET /api/me/voice` also gives the languages. The rules have no number of their version in the table: the API gives a hash of what was seen, as for limits.
- The button is **Try again** after a failure, with **Discard** beside it, and says **Writing down…** meanwhile. Closing the box ends a recording and uses it. What is typed after the end of the recording stands after the spoken text. What arrives while a message is being sent waits until that is out.
- A blank is also put after the text, if a letter follows.
- Silence is where no sample is louder than 0.003 of the largest. The container listens for a voice in the rest.

## 11. What was not tried

| What | The smallest trial | Needs |
|---|---|---|
| How well `small` and `turbo` hear the people who will use it, with names of functions | the same ten sentences with both | a microphone. The desktop app has `small` in its settings today |
| Recording in Firefox and Safari, on iOS and Android; there also with the app in the background | 10 s on each | the devices |
| Whether a refusal arrives while the browser still sends, direct and behind a proxy | 3.8 MB and a 403 | Chromium: in the tests; the proxy: by hand |
| `Ctrl+Shift+.` on desktops with an input method | press it | the machines |
| A graphics card | – | left out |
