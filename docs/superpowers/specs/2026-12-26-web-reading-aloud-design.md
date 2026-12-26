# Reading aloud: Claude speaks back

Status: draft, 2026-12-26, for the user to check. The user wants "Eleven Labs and Amazon Polly to allow the agent to speak back", with settings that can be enforced, and says that sending text to the service an admin has set up is fine. All other decisions are **(mine)**.
*Read* means read in official documentation, with a link, on this day. *Assumed* means not; [section 12](#12-what-was-not-tried) lists that. Nothing was sent to ElevenLabs or AWS.

Builds on the rules of dictation (`2026-12-26-web-dictation-design.md`) and its way to pass sound on. Polly also needs the work on Bedrock.

## In short

1. A switch **Read aloud on this device**. With it, the page says when a terminal of Claude is done, failed or needs the person: "Tests, on dev box: done."
2. At a Claude terminal, **Read the last answer** reads what Claude said last, when asked.
3. The voices are those of the device at first: free, and nothing leaves it. If an admin allows it, also those of ElevenLabs or Amazon Polly.
4. **One device speaks for a person, and one tab on it.** Switching it on somewhere else moves it there.
5. **Stop** ends it at once, and what was not spoken yet is not paid for.
6. Code, tables, addresses and what looks like a secret are left out. That is a filter and not a promise.
7. Each person has a number of characters in a month, set by admins, who see numbers and never text.

| Word | Meaning |
|---|---|
| announcement | one short sentence of ours about a terminal, by itself |
| answer | the text that Claude ended its last turn with, on request |
| voice service | ElevenLabs or Amazon Polly, as an admin has set it up, with a name and a key |
| voice of the device | one that the browser says is `localService` |
| piece | a part of an answer, at most 900 characters, that ends with a sentence |

## 1. How it is today

- `GET /api/agents` says how each terminal of Claude is: `needs_you`, `done`, `failed` and others, each with a number `change` that grows. `static/agents.js` asks every 10 s, or 30 s in a hidden tab, but at a terminal only while somebody is there. The service itself looks at the systems every 10 to 30 s.
- A hook in the system writes down the end of each turn, with the first 1,000 characters of Claude's answer, in the system's memory (`/dev/shm`). The service makes at most 200 characters of it, without code, and keeps them only in memory. The setting `agent_messages` switches that off; then the hook writes no text at all.
- Notifications on devices tell the same as an announcement would, silently.

## 2. Voices

*Read*; prices in US dollars for 1,000,000 characters, without tax.

| | Device | ElevenLabs | Amazon Polly |
|---|---|---|---|
| Text leaves the house | no | yes | yes |
| Call | [`speechSynthesis`](https://developer.mozilla.org/en-US/docs/Web/API/SpeechSynthesis) in the browser | [`POST /v1/text-to-speech/{voice}/stream`](https://elevenlabs.io/docs/api-reference/text-to-speech/stream) | [`POST /v1/speech`](https://docs.aws.amazon.com/polly/latest/APIReference/API_SynthesizeSpeech.html), signed |
| Price | none | [Flash $40, v4 $80](https://elevenlabs.io/pricing/api) | [standard $4, neural $16, generative $30, long-form $100](https://aws.amazon.com/polly/pricing/) |
| Free | all | 20,000 characters a month with Flash. Whether the free plan may be used at work is not on that page: look in its terms | 5 million a month standard; 1 million neural in the first 12 months |
| For each request | [perhaps 32,767 characters](https://webaudio.github.io/web-speech-api/) | [40,000 with Flash v2.5](https://elevenlabs.io/docs/overview/models) | [3,000 billed characters, 10 minutes of sound](https://docs.aws.amazon.com/polly/latest/dg/limits.html) |
| At once | one | 4 on the free plan, 10 on Creator, for Flash | 8 a second neural and generative, 80 standard |
| Keeps | – | [text and sound, by default](https://elevenlabs.io/docs/eleven-api/resources/zero-retention-mode); `enable_logging=false` for Enterprise only | AWS contradicts itself: the [guide](https://docs.aws.amazon.com/polly/latest/dg/security-best-practices.html) says it "does not retain the content of text submissions", the [FAQ](https://aws.amazon.com/polly/faqs/) that it "may store and use text inputs" to improve its services |

For Polly the page says what is worse, "may keep it", with AWS's [opt-out for the organisation](https://docs.aws.amazon.com/organizations/latest/userguide/orgs_manage_policies_ai-opt-out.html). **(mine)**

What it costs: an answer of 1,500 characters is about 6 cents with Flash, 2.4 cents with neural Polly, 0.6 cents with a standard voice. An announcement has about 40 characters.

**Proposed at first:** Flash v2.5 (`eleven_flash_v2_5`: quick, 32 languages, half the price) and Polly's neural voices. An admin chooses the model or engine at the voice service; a person chooses the voice.

**Browser voices that are not `localService` are not offered (mine).** *Read*: such a voice comes from a [remote service](https://developer.mozilla.org/en-US/docs/Web/API/SpeechSynthesisVoice/localService), which would be the browser maker's. No admin set that up, and nobody would know.

## 3. What is read

**Announcements** are made by the service from words of its own, the terminal's and the system's name:

| State | Sentence |
|---|---|
| `done` | "Tests, on dev box: done." |
| `needs_you` | "Tests, on dev box: Claude asks for permission." With the reason that the overview has |
| `failed` | "Tests, on dev box: failed." |

**Nothing of what Claude said is in an announcement.** It can come while others are in the room, and what it costs stays small. The names do go to the voice service, and the page says so.

Not announced: what somebody has in front of them, as with notifications; what is older than a minute; what is over before its turn. If more than three wait, one sentence: "Five terminals need you, or are done." They wait for an answer that is being read, and come after it.

**The answer**, on request only. Reading each answer by itself was considered and is left out: long, dear with a voice service, and said to whoever is near. It can become a choice when announcements have proved good.

Where its text comes from:

| Way | |
|---|---|
| Claude Code's transcript | no: *read*, the [file need not have the last message](https://code.claude.com/docs/en/hooks) when the turn ends |
| what is on the terminal's screen | no: frames, colours, cut lines |
| **the hook that is there** | yes. *Read*: `last_assistant_message` of `Stop` is meant for "read-aloud or notification hooks" |

The hook writes a second file next to its report, with at most **15,000 characters**, readable only by the system's user and gone with the terminal. The service reads it only when somebody asks for it, and not with each look. It stays in the system's memory until the next answer. **If `agent_messages` is off, there is none**, and the page says so. An answer from before the update of the service is not there either: only terminals that were opened after it write it.

## 4. What is left out

`speech::of(answer)`, in the service, before anything is sent or shown to a voice:

| In the answer | Spoken |
|---|---|
| block of code | "Here is code." Several in a row: once |
| table | "Here is a table." |
| code within a line | its words, if it is at most 40 letters, digits and `_ - . /`: `run_tests` is read as "run tests". Else "code" |
| address | the host: "a link to example.com" |
| path | its last part |
| heading, list, bold | the words, with a pause |
| signs without a letter, emoji | nothing |
| **looks like a secret** | "something that looks like a secret" |

As a secret counts: the beginnings that vendors use and `scripts/scan-secrets.sh` knows (`ghp_`, `sk-`, `AKIA`, …); a private key; a word of 20 characters or more with letters and digits in no pattern of words; what follows "password", "token", "key" or "secret" and `:`, `=` or "is", up to the blank. This also hides harmless things such as commit IDs, which nobody wants to hear.

**A password that is an ordinary word in an ordinary sentence is read, and sent to the voice service.** Nothing can prevent that but not asking. The README says so, and an admin who does not want it leaves voice services off for reading: then all stays on the device.

## 5. Through the service

```
page ──"read this terminal's answer"──> service ──(asks the system for the file)
page <──(number of pieces)───────────── service, which keeps the pieces in memory
page ──"piece 1"──> service ──(text)──> voice service
page <──(sound)──── service <──(sound)──
page ──"piece 2", while 1 is heard …
```

- **The page never sends text to be spoken.** Otherwise the filter could be passed by, and the service would be a free voice for anything.
- With a voice of the device the page gets the pieces as text and speaks them itself.
- A piece is asked for when the one before begins. So at most one is paid for in vain after Stop.
- Sound is MP3 (`mp3_44100_64` from ElevenLabs, `mp3` from Polly), at most 2 MiB for a piece, passed on as it comes and never kept.
- The pieces stay in the service's memory for 10 minutes at most: one reading for each person, 32 for all.
- All of it is `POST`: nothing that costs money happens by following a link.

**Playing:** `fetch`, then `decodeAudioData` in one `AudioContext`. So `Content-Security-Policy` stays as it is, since there is no `<audio>` with a `blob:`. One context that was allowed once can play whatever comes later, which an `<audio>` for each piece could not on a phone (*assumed*).

## 6. When a browser may make a sound

*Read*: sound needs that the person [has done something on the page](https://developer.mozilla.org/en-US/docs/Web/Media/Guides/Autoplay). Chrome also allows it for an [installed app](https://developer.chrome.com/blog/autoplay) and for sites where the person often plays sound. iOS has [always wanted a touch](https://webkit.org/blog/6784/new-video-policies-for-ios/).

- Pressing the switch is that. The page says "Reading aloud is on" with the chosen voice, so one hears that it works, and how loud it is.
- After the page is loaded again, the context is `suspended`. Then the page shows "Click or press a key, so that this page may speak", and the first press on anything resumes it. What was to be announced meanwhile is dropped: nobody wants to hear old news.
- A device that sleeps, a phone with its screen off and a browser that is closed say nothing. **Notifications are for that**, and the switch says so.
- In a hidden tab browsers slow down timers, so an announcement can come a minute late there (*assumed*).

## 7. Who speaks

**Across devices:** the service remembers for each person the one device that speaks. The switch claims it, with an ID that the browser made up and keeps (`localStorage`). An announcement for another device is refused, and that one shows "Reads aloud on another device now", with **Speak here**. So phone and desk never speak at the same time.

**Across tabs:** each terminal is mostly a tab of its own. The tab that holds the [Web Lock](https://developer.mozilla.org/en-US/docs/Web/API/Web_Locks_API) `triple-c-speaks` speaks. If it is closed, the next one gets the lock. That tab asks for `/api/agents` every 10 s also when it is hidden or nobody is there; all others go on as today. If browsers have no such API, only the tab in front speaks.

**The last answer** is read in the tab where it was asked for, on any device, without claiming anything. It stops what is being said in other tabs (`BroadcastChannel`).

**Dictation** stops all speech at once, and nothing begins while it records: else the microphone hears it.

## 8. In the page

- In the menu, **Reading aloud**: the switch for this device, the voice with **Try it**, how fast (0.8 to 1.5), which of the three states are announced. Voice, speed and states are remembered for the person; the switch for the device.
- At a Claude terminal: **Read the last answer**. While it reads: **Stop**, and "Piece 2 of 5". Ctrl+Shift+, does the same, begins and stops.
- **Voice for this terminal**, below the terminal's name: "As usual", or another. So one hears which one speaks. It is remembered until the terminal ends.
- Before the first use of a voice service, and again if an admin changes its kind or region: "What is read aloud is sent to **ElevenLabs** (“Office”), which may keep it."
- For a screen reader: its users have a voice. The switch is off for everybody, nothing starts by itself, and what is announced is also in the overview as text. The status says "Reading" and "Stopped", never the text itself.

## 9. Rules, and what it may cost

Dictation has one engine in the house and needs no more than on and off. **Voice services, their keys, the counts and the month's limit begin here.**

**Voice services** are set up by admins under **Voice**: kind (ElevenLabs or AWS), name, region, key, for AWS also a role, and the model or engine. Hosts are a closed list: `api.elevenlabs.io` and [its regions](https://elevenlabs.io/docs/overview/administration/data-residency), which are for Enterprise, and Polly's. The key is sealed as those of backends are, together with kind and region, and never shown again. **Test** makes one sentence of ours. An [ElevenLabs key](https://elevenlabs.io/docs/api-reference/authentication) should have only the right to Text to Speech and a quota: a second wall.

A rule (everybody's or a group's, the table of dictation) gets four parts. With several groups that have a rule, the strictest of each part counts: off before allowed, only the voice services that all of them have, the lowest number.

| Part | At first |
|---|---|
| reading aloud: off, allowed | allowed, since voices of the device cost nothing and send nothing |
| voices of voice services | **off** |
| which voice services | all |
| characters a month, for each person | 100,000: $4 with Flash, $1.60 with neural Polly. 0 for no limit |

**To enforce one provider**, the list has only that one. To enforce that nothing leaves the house: voices of voice services off. An admin's page shows next to the number what that is in dollars, with the prices above and their date. That is an estimate and says so.

Characters are counted before each piece is asked for, and taken off again if it was not made. Announcements count too. When the month is used up, the page goes on **with a voice of the device** and says so once. For answers it asks first, since the voice changes.

The counts are in a table by person, month (UTC) and voice service: characters and requests, never text. Admins see all, each person their own, for 13 months.

## 10. Polly and AWS

A voice service of kind `aws` has what a Bedrock backend has: region, key, role, through `aws::sts::Sts`, with `polly:SynthesizeSpeech` and `polly:DescribeVoices` in the session policy. One POST with JSON, signed by `aws::sign` with the service name `polly`, to `polly.REGION.amazonaws.com`. No SDK, no new dependency. **No second way to credentials.** In GovCloud the hosts have the same form; which engines a region has, AWS says when asked, and **Test** shows it.

The credentials stay in the service, in memory, for at most an hour. The session is called `triple-c-voice`, so CloudTrail shows the installation and not the person.

Lists of voices ([`DescribeVoices`](https://docs.aws.amazon.com/polly/latest/APIReference/API_DescribeVoices.html), [`GET /v2/voices`](https://elevenlabs.io/docs/api-reference/voices/search)) are kept for an hour. A voice that a person chooses must be in the list, so no request puts anything into a path. ElevenLabs' list has the voices that the account has, also cloned ones: **whoever may use the voice service may use them all.** The page tells the admin.

## 11. Errors in words

| What | What the person reads |
|---|---|
| no answer yet, or the terminal is from before the update | "There is no answer to read yet." |
| `agent_messages` is off | "Claude's answers are not passed on: the setting “Messages in the overview” is off." |
| only code | "The answer has only code." |
| the voice service does not answer or refuses | "“Office” does not answer. Read it with a voice of this device?" |
| the chosen voice is gone | the first of the same language is taken, and the page says so |
| the device has no voice (some Linux desktops) | "This browser has no voices of its own." |
| switched off meanwhile | "Reading aloud was switched off by an admin." It stops |

An announcement that fails is not repeated and asks nothing; the status says it.

## 12. What was not tried

| What | The smallest trial | Needs |
|---|---|---|
| ElevenLabs: sound with our request, time until it begins | one announcement and one piece of 900 characters | **a key**, 4 cents |
| Polly through STS with our signature, neural and generative | the same | **a key or a role**, 3 cents |
| How large 900 characters are as MP3 from both | the same trial | |
| iOS: one `AudioContext` for later sound; the mute switch; the installed app; music that is playing | switch on, wait 5 minutes, one announcement | an iPhone |
| Firefox and Safari: `localService`, `cancel()` in the middle, Chrome's known stop after some seconds of one utterance | an answer of three pieces with a voice of the device | the browsers |
| How late a hidden tab is after 10 minutes | one announcement | – |
| How the filter does with real answers | 50 answers of one's own systems, read as text, before anything is sent | an hour of the user's |
