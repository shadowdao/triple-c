# A writing box under the Claude terminal

Status: draft, 2026-12-26, for the user to check. The user asked for spell check at the Claude terminal, for pictures by Ctrl+V if possible, and that the pure terminal stays. Agreed: an optional box under the terminal, a normal text field with the browser's spell check, several lines, sent only on purpose. All other decisions are **(mine)**.
*Read* means read in official documentation, with a link. *Tried* means run on this day with Claude Code 2.1.346 in the sandbox image, in tmux with the image's own configuration, against a made-up API and without a network. *Assumed* means neither; [section 10](#10-what-was-not-tried) lists that.

## Why

A terminal draws characters on a canvas, so no browser checks the spelling there. A longer message is hard to write and correct in it, and on a phone more so. Pictures cannot be pasted: Claude Code looks for them in the clipboard of its own machine, which here is the system and not the person's.

The box is also the place where dictated text will land (`2026-12-26-web-dictation-design.md`).

## In short

1. A button **Write** at a Claude terminal opens a box below it. Whether it is open is remembered for the person, on all their devices. It is closed at first.
2. **Enter makes a new line. Ctrl+Enter, or Cmd+Enter, or the button Send sends.** Nothing else does.
3. The service puts the text into Claude's prompt, looks whether it really stands there, and only then presses Enter. If anything is not as expected, it does not press Enter, the text stays in the box, and the page says what to do.
4. If Claude asks something or shows a menu, nothing is put in at all. Questions are answered in the terminal.
5. Pictures come by Ctrl+V, by dropping them, or with a button: at most 6 for each message. They get smaller in the browser, go into the system, and Claude gets them as pictures.
6. The terminal works as before, with one addition: Ctrl+V with a picture and no text opens the box with it.

| Word | Meaning |
|---|---|
| box | the field below the terminal, with its pictures and buttons |
| prompt | where Claude Code itself takes text, inside the terminal |
| put in | text gets into the prompt, and no key is pressed |
| send | put in, and then Enter |

## 1. How it is today

- What is typed goes as bytes over a WebSocket to `tmux attach` in the system. Ctrl+V pastes text through xterm.js, a picture is ignored.
- `terminals::run` runs a command in the system as `claude`, with values in its environment and never in its arguments, which every process can read.
- The in-container agent has `PUT /v1/files` ([protocol](2026-11-13-triple-c-agent-protocol.md)). The service does not use it yet.
- `reports/look.sh` asks `claude agents --json` how each Claude is doing: `idle`, `busy`, or `waiting` with a reason.
- A request's body is read into memory as a whole: at most 1 MiB for each user at a time, 8 MiB for all.

## 2. How Claude Code takes text and pictures

*Tried*, unless it says something else.

| What was done | What happened |
|---|---|
| Text pasted with brackets (`tmux paste-buffer -p`), then Enter | sent exactly as it was, also with empty lines, 40 lines, 20,000 characters, Japanese, Hebrew, emoji |
| More than some lines, or very long | the prompt shows `[Pasted text #1 +39 lines]`, and Claude gets the whole |
| A tab | becomes four spaces. Blanks at the end are cut off |
| A backslash as the last character, then Enter | **not sent**: it means "new line". With a blank after it, it is sent |
| `e` and an accent as two characters | shown and sent as one |
| Text that begins with `!` | runs as a **shell command**, without a question |
| Text that begins with `/` | is a command. `/mod` and Enter ran **`/model`**: Enter takes the suggestion, not what was written |
| Claude is working | the message waits in Claude Code's queue and is sent when the turn allows |
| **A permission question is open**, words or `1` pasted | nothing is approved. A prompt appears below the question with the text in it, and Enter then sends that text. The question stays open |
| **Claude asks with choices** (`AskUserQuestion`), words pasted | they land in "Type something else", and **Enter would give them as the answer** |
| A menu such as `/model`, words pasted | they are lost, and **Enter would choose** what is marked |
| Something is typed in the prompt already | the pasted text is added to it |
| vim mode, also in NORMAL; full-screen drawing; 38 columns; 12 rows | works like the rest |
| A path of a picture pasted alone, or several with blanks or line ends between them | each becomes `[Image #1]`, and Claude gets the picture itself |
| The same path within a sentence | stays text |
| A path to a file that is missing, or is no picture | stays text |
| A picture of 2000×1500 with noise, 9 MB | Claude Code makes a JPEG of it. That took about a second |
| The file is deleted after pasting and before Enter | the picture is sent all the same. Claude also gets the file's path as text |
| `claude agents --json` with ten running | answers in 0.03 s. Says `waiting` for permission, choices, plans and menus; `idle` in shell mode and in the search with Ctrl+R |

*Read*: pictures can be given by dragging, pasting or [as a path](https://code.claude.com/docs/en/common-workflows#work-with-images). Messages that are sent while Claude works are [queued](https://code.claude.com/docs/en/interactive-mode). A `UserPromptSubmit` hook gets the [submitted text](https://code.claude.com/docs/en/hooks), with pasted text in full.

## 3. How text gets in

| Way | |
|---|---|
| The page types the text and Enter into the WebSocket | no: it cannot know what is on the screen when Enter arrives. An answer to a question or a choice in a menu would be one lost race away |
| The page reads xterm.js's buffer first | no: the same race, across the network |
| `claude -p`, or an SDK beside the terminal | no: another conversation |
| **One script in the system that looks, puts in, looks again and then presses Enter** **(mine)** | yes. All of it takes about 0.3 s, and what it looks at is where it types |

The script, in this order:

1. The terminal's first pane runs `claude`. If not: `elsewhere`. It is there: if not, `gone`.
2. Claude Code says `idle` or `busy`. `waiting`: `asks`. No answer: `unknown`.
3. The prompt is empty: the cursor stands right after the sign `❯`, nothing but a faint hint follows, and the line below is the frame. If not: `draft`. This also holds back text in shell mode, in the search and in an editor.
4. Pictures are pasted first, as paths alone. It waits up to 10 s until the prompt has as many `[Image #n]` as there are pictures.
5. The text is pasted, with brackets. It waits up to 3 s until the row with the cursor is the end of the text, or stands for it.
6. Claude Code is asked again, and must still be `idle` or `busy`.
7. Enter. Then up to 3 s until the prompt is empty again, or something is asked: `sent`.

Whenever 4 to 7 do not go as expected, the answer is `left`: **the text may stand in the prompt, and nothing more is pressed.** The script never clears the prompt, never presses Escape, and presses Enter at most once.

**What if a question comes between 3 and 7?** *Tried*, with the first checks taken out: for all three (permission, choices, menu) the script ends with `left` and nothing was approved, answered or chosen. Between 6 and 7 a few milliseconds remain. A permission question that comes then does not get the Enter, since the message is in the prompt (section 2). Choices that come then would only get it if they took the keys within that time, with the message still in the prompt. That was not seen, and cannot be excluded.

**Commands are only put in, never sent (mine).** If the message begins with `/` or `!`, the service asks for `put`. The page says: "This is a command. It stands in Claude's prompt: check it, and press Enter there." The reason is the `/mod` above: what runs may not be what was written.

What the service does with the text before: line ends become `\n`; all control characters but line end and tab go, so no text can end the brackets or press a key; blanks at the end go; if a backslash is last, a blank follows. The page composes accents first (`normalize("NFC")`). Without that the script answers `left`, which is safe but useless.

At most 40,000 bytes for each message. One at a time for each terminal: two would type into each other.

## 4. What the person sees

Below the terminal, only at one of kind Claude:

- The field: 3 lines, grows to 8, then scrolls. `spellcheck="true"`, `autocapitalize="sentences"`, `lang` of the page left out, so that the browser takes the person's own languages. Label: "Message to Claude".
- Below it: **Send**, **Add pictures**, **Close**, and the line for what happened, a `role="status"`.
- One line of help: "Enter: new line. Ctrl+Enter: send. Esc: back to the terminal."

| Key | Where | What |
|---|---|---|
| Ctrl+Enter, Cmd+Enter | field | sends |
| Enter | field | a new line. While an input method composes, nothing of ours |
| Esc | field | to the terminal; the text stays |
| Ctrl+Shift+Down | terminal | to the field; opens it if it is closed. As Ctrl+Shift+Up goes to "All systems" |
| Tab | field | the next button: no trap |

A single Enter that sends is what chat programs do. It is not here: a message to Claude can start work that costs money, and on a phone Enter is the only way to a new line. It can become a choice later.

On a phone the box is below the terminal and above the keyboard (`interactive-widget=resizes-content` is there already). The terminal is fitted anew when the box opens, grows or closes. If less than 6 rows of the terminal would be left, the field stays at 2 lines.

What is in the box is a draft: leaving the page asks first, as for other drafts. It is not saved anywhere, neither at the service nor in the browser, and is lost with the page. **(mine)**: a message can hold secrets, and a lost tab is rare.

When it was sent, the box empties, and the focus stays in it. In all other cases it keeps everything:

| Answer | What the page says |
|---|---|
| `put` | "It stands in Claude's prompt. Press Enter there to send it." For a command the sentence of section 3. The box empties |
| `left` | "Not sent. The text may stand in Claude's prompt: look there. If it does, press Enter there and empty this box." |
| `draft` | "Something is already typed in Claude's prompt. Send or clear it in the terminal first." |
| `asks` | "Claude asks something, or shows a menu. Answer it in the terminal first." |
| `elsewhere` | "Claude does not run in this terminal any more." |
| `gone` | "This terminal has ended." |
| `unknown` | "Claude Code does not say how it is doing. Try again in a moment, or paste the text into the terminal." |
| `no-picture` | "A picture is not in the system any more. Add it again." |
| no answer, or cut off | "It is not known whether this was sent. Look in the terminal before you send it again." |
| any answer that is none of these | as for "no answer" |

After `left`, sending again gives `draft`, so nothing is sent twice.

## 5. Pictures

**Into the box:** Ctrl+V, dropping on the box or the terminal, or **Add pictures**, which on a phone also offers the camera. If the clipboard has text and a picture, as from a spreadsheet, the text is taken. In the terminal only a clipboard without text goes to the box; everything else stays as it is.

**In the browser** each is drawn on a canvas: at most 2000 pixels on the longer side, then PNG; if that is more than 700 KiB, JPEG with quality 0.9, 0.8, and so on to 0.5, then half the size. This has three reasons **(mine)**: it fits the limits for bodies that are there, so the service needs no more memory; the place where a photo was taken and other data in the file are gone; and what arrives is a picture the browser could read. A picture shows small, drawn on a canvas too, so `Content-Security-Policy` stays as it is. An animation becomes its first frame.

**Into the system:** `POST …/pictures` with the bytes. The service looks at the first bytes (PNG or JPEG, nothing else), makes up the name, and writes it with the agent's `PUT /v1/files` to `/tmp/triple-c-pictures/<terminal>/<uuid>.png`, mode 0600, owned by `claude`. No name of the person's ever gets there.

| Limit | |
|---|---|
| for each message | 6 |
| for each picture | 700 KiB |
| kept for each system | 100 files; the oldest go first |
| kept for | 24 hours, looked at with each new picture |

They are not deleted right after sending: Claude gets the path too, and may look again. When a terminal is ended on the page, its folder goes. `/tmp` is lost when a system is rebuilt. While a system is stopped, nothing is deleted; the next new picture does it.

**What Claude gets** is the picture itself, without asking for permission to read a file. If Claude's model or backend cannot see pictures, Claude Code says so in the terminal, as for any other picture.

**If it does not work**, the text and the picture stay in the box:

| What | What the page says |
|---|---|
| the browser cannot read it (HEIC outside Safari, SVG, damaged) | "This browser cannot read “name”. Save it as PNG or JPEG." Nothing was sent |
| the system does not answer, or is too old for files | "The system did not take the picture. Try again." |
| the disk is full | "The system has no room for the picture." |
| Claude Code does not take it as one | `left`, after 10 s |

## 6. Who may do what

- Only who may type into the terminal: the owner. For everybody else the system does not exist, 404 as at its other routes. Admins cannot send.
- No admin setting. The box can do nothing that typing cannot. **(mine)**
- Sending counts as a use of the session, and as a use of the system.
- The activity log says nothing of messages and pictures, as it says nothing of what is typed. Logs of the service have the kind of failure, and never text, sizes or names.

## 7. How it is remembered

A table `preferences` with one row for each user: `writing_box`. Not one of the settings for Claude Code: those are for terminals, have levels and can be enforced, and none of that fits. Dictation and reading aloud add their columns here.

## 8. What the operator has to do

Nothing. No setting, no address, no new right, no more memory. The migration adds one table. Systems need nothing: the script comes with each message, `tmux`, `jq` and the agent are in the image.

## 9. What happens when Claude Code changes

The script reads the screen, and a later version can look different. Then `is_empty` or `has_text` fail, and the answer is `draft` or `left`: **a new look can only make the box stop working, not send something wrong.** The test against the real Claude Code (`web/e2e/writing`) runs in CI with the image's version. Claude Code updates itself in the systems, so it can be newer there: the README says what to do then (paste into the terminal), and the service logs `left` and `draft` with Claude Code's version, so that an operator sees it.

An interface of Claude Code for this would be better. *Read*: hooks get messages and can add to one, but none can start one, so there is none for a running terminal.

## 10. What was not tried

| What | The smallest trial |
|---|---|
| Spell check in the field in Firefox and Safari, and on phones | open the page, write "helllo" |
| Ctrl+V of a picture in Firefox and Safari: whether `paste` comes in xterm.js's own field without text | one screenshot, pasted into the terminal |
| The camera and the picker on iOS and Android | one photo on each |
| Firefox with "resist fingerprinting": a canvas gives noise back | one picture with the setting on. If so, say it in words |
| Ctrl+Shift+Down with a screen reader or a desktop that uses it | press it; the button does the same |
| Claude Code's own screen reader mode, which draws no frame | start it so and send: expected `draft`, so the box does not work there. If it matters, a second way to know the prompt |
| An external editor (Ctrl+G) while a message is sent | the image has no `vi`, so it did not open. Expected `draft` or `left` |
| Versions of Claude Code other than 2.1.346 | the check in `web/e2e/writing`, with another image |
