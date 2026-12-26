# Dictation: speak to Claude

Status: draft, 2026-12-26, for the user to check. The user wants to speak to Claude, as in the desktop app; says that the voice may go to the service that an admin has set up; and wants settings that can be enforced. All other decisions are **(mine)**.
*Read* means read in official documentation, with a link, on this day. *Measured* means run on this day in a container of our own. *Assumed* means neither; [section 12](#12-what-was-not-tried) lists that. Nothing was sent to ElevenLabs or AWS.

Needs the writing box (`2026-12-26-web-writing-box-design.md`). Amazon Transcribe also needs the work on Bedrock.

## In short

1. The writing box gets a button **Dictate**. Press it and speak, press again: the text lands in the box, where the cursor is. **It is never sent by itself.**
2. Who turns it into text is a **voice service** that an admin has set up: a container of one's own with Whisper, or ElevenLabs. Amazon Transcribe comes last, after a trial. Without a voice service there is no button.
3. The browser records up to 2 minutes and sends it when the person has stopped. The service passes it on and keeps nothing: no sound, no text, no file.
4. Admins allow it or switch it off, for everybody or a group, say which voice services may be used, and how many minutes in a month. **One service allowed is one enforced.**
5. Admins see minutes for each person, month and service, and never what was said.

| Word | Meaning |
|---|---|
| voice service | what turns sound into text (and, with the next plan, text into sound); has a kind, a name, and a key or an address |
| recording | what was said between two presses. Only the tab has it as a whole |
| rule | what admins allow, for everybody or for a group |

## 1. How it is today

The desktop app records with an `AudioWorklet`, sends WAV with 16 kHz to a local container (`stt-container/`, faster-whisper), and types the text into the terminal without Enter. The web service has nothing of this. No page may use a microphone or has asked for it.

Claude Code has a dictation of its own, `/voice`. It takes the microphone of the machine that it runs on, and that is the system, which has none.

## 2. Voice services

*Read* or *measured*; prices in US dollars, without tax.

| | Whisper container | ElevenLabs Scribe v2 | Amazon Transcribe |
|---|---|---|---|
| Sound leaves the house | no | yes | yes |
| Call | `POST /transcribe`, a form with `file` and `language` ([source](../../../stt-container/server.py)) | [`POST /v1/speech-to-text`](https://elevenlabs.io/docs/api-reference/speech-to-text/convert), a form with `model_id=scribe_v2` and `file` | [streaming](https://docs.aws.amazon.com/transcribe/latest/dg/streaming-setting-up.html) over HTTP/2 or WebSocket. The other way needs a file in S3 |
| Takes our recording | as WAV | as it is, with `file_format=pcm_s16le_16`, "lower latency" | in pieces |
| Price | the machine | [$0.20 an hour](https://elevenlabs.io/pricing/api) | [$0.01 a minute](https://aws.amazon.com/transcribe/pricing/), so $0.60 an hour; by the second |
| Limits | one at a time | [8 at once on the free plan, 20 on Creator](https://elevenlabs.io/docs/overview/models); at least 0.1 s | quotas of the account |
| Keeps | nothing | [sound and text, by default](https://elevenlabs.io/docs/eleven-api/resources/zero-retention-mode). `enable_logging=false` is for Enterprise only | [may keep it to improve AWS's services](https://aws.amazon.com/transcribe/faqs/), unless the [organisation opts out](https://docs.aws.amazon.com/organizations/latest/userguide/orgs_manage_policies_ai-opt-out.html) |
| Languages | many, best in English (*assumed*) | 90+ | [its list](https://docs.aws.amazon.com/transcribe/latest/dg/supported-languages.html); has to be said |

**Whisper, measured** in the image `triple-c-stt` with 4 processors and speech made by a program, so this says something of time and memory and little of how well it hears people:

| Model | Memory at most | 4 s of speech | 75 s of speech | On disk |
|---|---|---|---|---|
| tiny | 0.4 GB | 0.2 s | 7 s | together |
| base | 0.6 GB | 0.4 s | 15 s | 0.7 GB for |
| small | 1.4 GB | 0.8 s | 41 s | all three |

tiny got words wrong that the others did not ("The Terminal code", "setting module"). **base is recommended for trying it out, small if the machine has 2 GB to spare.** The server does one recording at a time: with a second one it, and even `/health`, waits until the first is done. It has no key and no limit on size. So the queue, the limits and who may use it are the work of this service, and the container stands on a network where only this service reaches it. Its code is not changed: the desktop app uses the same image. **(mine)**

**Which to begin with (mine):** the container and ElevenLabs. They take a finished recording in one request. Transcribe takes a stream that ["is as close to real-time as possible"](https://docs.aws.amazon.com/transcribe/latest/dg/streaming.html). Whether it takes a finished recording faster than it was spoken is not written anywhere. If not, a minute of speech means a minute of waiting, and it would need another way through the service. One trial with a key settles it, and only then is it built (task 6).

**ElevenLabs' `enable_logging=false`** is a switch at the voice service, off by default, with the words "Only for Enterprise plans". Hosts are a closed list: `api.elevenlabs.io`, and those for [EU, India and Singapore](https://elevenlabs.io/docs/overview/administration/data-residency), which are for Enterprise too and have keys of their own.

## 3. Recording

**An `AudioWorklet`, not `MediaRecorder` (mine).** *Read*: Safari's `MediaRecorder` makes [MP4 with AAC](https://webkit.org/blog/11353/mediarecorder-api/), Chromium and Firefox make WebM or Ogg with Opus. What is made would differ by browser, and the length would only be known after decoding. An `AudioWorklet` is in [all browsers since 2021](https://developer.mozilla.org/en-US/docs/Web/API/AudioWorklet) and gives samples. They are the same everywhere, their number is the length, and the desktop app does the same.

- `getUserMedia({audio: {channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true}})`, only after a press. The microphone is let go as soon as the recording ends: no track stays open.
- The `AudioContext` has the browser's own rate. Asking for 16 kHz fails in Firefox, which [refuses a microphone with another rate](https://bugzilla.mozilla.org/show_bug.cgi?id=1674892) (being changed). Afterwards an `OfflineAudioContext` makes 16 kHz, one channel, 16 bits: 32,000 bytes for each second.
- At most **120 seconds**. From 110 on the page says so; at 120 it stops, and what was said is used. Less than 0.5 s, or silence, is not sent: "Nothing was heard." Whisper invents sentences for silence.
- If the tab gets hidden, the recording goes on: people look things up while they speak. If the microphone is taken away (`ended`, a call on a phone), it stops, and what was said is used.
- If sending fails, the recording stays in the tab until it worked, is thrown away or a new one begins: **Try again** and **Discard**.

**Permission.** The browser asks, and [must show](https://developer.mozilla.org/en-US/docs/Web/API/MediaDevices/getUserMedia) that the microphone is on. Until now no page here says anything about it. From now on all pages say `Permissions-Policy: microphone=()`, and `/terminal` says `microphone=(self)`; camera and location are `()` everywhere. The file dialog of a phone may still offer the camera, since that is not this permission. Not every browser knows the header; it only adds a wall. `Content-Security-Policy` stays: the worklet is a script of this origin.

## 4. Through the service

```
tab ──(whole recording, length known)──> service ──(passed on piece by piece)──> voice service
tab <──────────────(text)─────────────── service <──────────(text)──────────────
```

`POST /api/voice/transcriptions` has the bare samples as its body. The service makes the WAV header itself, so nothing but numbers comes from the browser. The length is in `Content-Length`, so the seconds are known before anything is passed on.

**The recording is passed on and not collected.** Today a body is read as a whole, at most 1 MiB for each user. Two minutes are 3.8 MB, and `memory.rs` has less than 1 MiB left of 2 GiB. So this route is the first whose body is a stream. It takes about 64 KiB at a time.

| Limit | |
|---|---|
| for each recording | 0.5 to 120 s; 3,840,000 bytes |
| for each person | 1 at a time, 20 in a minute |
| for all | 4 passed on at a time |
| for a Whisper container | 1 at a time; 8 more wait up to 60 s |
| time | 120 s to arrive, 120 s for the answer |
| text | 32 KiB |

While it waits, the page says "2 before you". That comes from the count at the start; it is not updated.

**Memory:** 4 streams with TLS in and out are about 5 MiB with the reserve. With web ports that fits into the 2304 MiB of the example file. Without them, `2g` was enough until now, and is not any more: **with voice, the 2304 MiB are needed.** The example has them. The page for admins says so when the first voice service is added.

**Nothing is kept:** no sound and no text in the database, a file or a log, neither when it works nor when it fails. The answers of voice services go to the log as a kind and a status, without their text. What ElevenLabs or AWS keep is section 2; the page tells it to the admin when setting it up, and to each person before the first use:

> Your voice is sent to **ElevenLabs** (“Office”), which may keep it. Do not dictate passwords.

For a container: "Your voice stays with this installation." It is said once for each voice service, and again if an admin changes its address or kind.

## 5. In the box

- **Dictate** toggles. While it records: "Stop", the time, and a level bar, so that one sees whether something is heard. A `role="status"` says "Recording" and "Writing down…", not the seconds.
- The key is **Ctrl+.** in the field, and Ctrl+Shift+. from the terminal, which opens the box and begins. Esc while recording throws it away; it does not go to the terminal then.
- The text goes where the cursor was when the person **stopped**, or takes the place of what was marked then. A blank is put before it if one is missing. It can be undone with Ctrl+Z where the browser can (`document.execCommand("insertText")`, else `setRangeText`).
- The field can be written in while it works. The text belongs to the box in which recording began. If that terminal was left meanwhile, the text is thrown away: leaving asks first, since a recording counts as a draft.
- **It never presses Send, and no word that is spoken is a command.** "Send" and "Enter" are written down as words.
- The text has what `clean` of the writing box takes out taken out here too.

Language: a choice next to the button, remembered for the person: "As spoken" (Whisper and ElevenLabs find out), or one of a list, first the browser's. Transcribe needs one.

## 6. What admins do

`/admin`, a new part **Voice**:

- **Voice services:** kind, name, and by kind: address (Whisper), region of the host and key (ElevenLabs), region, key and role (AWS). **Test** sends one second of a tone that the service makes itself, and says whether the call was understood. The key is sealed as those of backends are, never shown again, and sealed together with kind and address, so that a new address needs a new key.
- **Rules**, one for everybody and one for each group that has one.
- **Use:** a table by person, voice service and month.

An address of a Whisper container may be `http` only if it is private, by the rule for backends (`Backend::is_private`). It is opened by the service and not by a system, so redirects are not followed, no proxy is used, and answers are bounded.

**There are no voice services of teams or persons (mine).** The user said that an admin sets it up. A person's own ElevenLabs key would be simple to add later: `backends` has shown how.

## 7. Rules, and what is enforced

| Part of a rule | |
|---|---|
| dictation | off, allowed. **Off for everybody until an admin allows it** |
| voice services | all, or some |
| minutes a month | for each person; 300 by default, 0 for no limit |

**Which rule applies.** A group's rule takes the place of everybody's, as with limits, so it can be tried with one group first. If a person is in several groups with rules, **the strictest of each part counts** (mine): off before allowed, only the voice services that all of them have, the lowest number. With limits for systems the highest counts. Here it is about what may leave the house, and "one of my groups allows it" must not win over "legal does not".

**Enforcing** is a rule with one voice service: nobody has a choice then. "Only our own container" is a rule with just that. There is no second switch that would say the same.

The rule is asked for each recording anew, in the statement that counts it. Groups are those of the last sign-in, as everywhere.

What a person chooses, among what is allowed: the voice service and the language. If what they chose is not allowed any more, the first allowed by name is taken, and the page shows it.

## 8. Counting

`voice_use` has a row for each person, month (UTC), voice service and direction. The seconds are added **before** the recording is passed on, in one statement with the check of the month's limit, so that two at once cannot both slip through. They are taken off again if the voice service was never reached or refused it; if it is not known, they stay.

The numbers are ours, not the bill. ElevenLabs' and AWS's own limits (*read*: an ElevenLabs key can have [a quota, only some rights, and only some addresses](https://elevenlabs.io/docs/api-reference/authentication)) are the second wall, and the README recommends them: only Speech to Text and Text to Speech, with a quota.

Each person sees their own number at the button's menu. Admins see all, for 13 months; older rows are deleted. When a person is deleted, their rows go.

## 9. What the operator has to do

Nothing for ElevenLabs but a key. For a container of one's own, a part to copy into `compose.yml` (`web/compose.voice.example.yml`):

- the image `ghcr.io/shadowdao/triple-c-stt`, by its digest; `WHISPER_MODEL=base`;
- a network of its own with the service, **no `ports:`**;
- `read_only`, `cap_drop: [ALL]`, `no-new-privileges`, `/tmp` in memory, a volume for the model, `mem_limit: 1g` (base) or `2g` (small), `cpus`;
- the first start fetches the model from Hugging Face, so it needs a way out once.

It can stand on another machine too. Then the way there is unencrypted unless a proxy with TLS is before it, and it has no password: a firewall has to let only this service through. A graphics card is not used by this image.

## 10. AWS

A voice service of kind `aws` has what a Bedrock backend has: region, key, role, and the same three ways, through `aws::sts::Sts` with a session policy that has only `transcribe:StartStreamTranscriptionWebSocket` (and with the next plan `polly:SynthesizeSpeech` and `polly:DescribeVoices`). **No second way to credentials, no SDK.** The credentials stay in the service, in memory, for at most an hour. The name of the session is `triple-c-voice`, so CloudTrail shows the installation and not the person.

Transcribe itself: a URL signed in its query, a WebSocket (`tokio-tungstenite`, which is there), and messages in [event stream encoding](https://docs.aws.amazon.com/transcribe/latest/dg/streaming-setting-up.html) with CRC-32, about 100 lines. AWS's page says at one place that each message over a WebSocket is signed, and at another shows messages without a signature. The trial settles that too.

## 11. Errors in words

| What | What the person reads |
|---|---|
| the browser refuses | "This browser does not let the page use the microphone. Allow it in the browser's settings for this address." |
| there is none | "No microphone was found." |
| another program has it | "The microphone cannot be used. Is another program using it?" |
| silence, or too short | "Nothing was heard." |
| nothing understood | "No words were recognised." |
| the month's limit | "Your 300 minutes for this month are used up. An admin can change that." |
| switched off meanwhile | "Dictation was switched off by an admin." |
| Whisper is busy | "Others are dictating. Try again in a moment." |
| not reached, 5xx, too slow | "The voice service “Office” does not answer. Your recording is still here." |
| the key is refused | "The voice service “Office” refuses. An admin has to look at it." The admin's page says what |

## 12. What was not tried

| What | The smallest trial | Needs |
|---|---|---|
| ElevenLabs with raw samples and our form | 5 s of speech, once; compare the seconds on their page | **a key**, some cents |
| Transcribe: a finished recording faster than spoken; signed messages or not | 60 s of samples, sent in 100 ms pieces without a pause; time until the last text | **a key or a role**, 1 cent |
| How well base and small hear people, with names of functions and other languages | ten sentences by the people who will use it, both models | a microphone |
| Recording on iOS, also in the installed app, and on Android | 10 s on each | the phones |
| Firefox and Safari: worklet, resampling, that the light goes off | 10 s each; the pages' tests run in Chromium with a made-up microphone | the browsers |
| `Ctrl+.` with input methods and desktops that use it (some have emoji there) | press it on each | the machines |
