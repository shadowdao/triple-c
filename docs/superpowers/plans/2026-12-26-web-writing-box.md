# A writing box under the Claude terminal: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development to implement this plan task by task.

**Goal:** A person writes a message to Claude in a normal text field, with spell check and pictures, and sends it on purpose.

**Architecture:** `src/message.rs` holds the rules for text, the script `src/message/say.sh` and the meaning of its answers. `src/pictures.rs` puts pictures into a system, through one new call of `AgentClient`. `static/write.js` is the box. `preferences.rs` remembers whether it is open.

**Spec:** `docs/superpowers/specs/2026-12-26-web-writing-box-design.md`. It decides everything that is not said here.

## Global constraints

- **Enter is pressed in one place only**: the last step of `say.sh`, at most once for each request, and only after both looks. No other code of this plan sends a key.
- The script never clears a prompt, and never sends Escape, Ctrl+C or a digit. `paste-buffer` always has `-p`.
- Text and paths go in the environment, never in arguments. The script unsets them before it starts anything.
- An answer of the script that is not one of its words is "not known", never "sent".
- Text, names of pictures and paths are in no log, no error, no activity entry and no `Debug`.
- No name from a request gets into a path: only a `Uuid` that was parsed, and an extension from a closed list.
- `Content-Security-Policy` stays as it is. No `blob:`, no `data:`, no inline style.
- No new dependency. No change in the connector, the agent, the image, the template, `app/` or `container/`.
- The sum in `memory.rs` does not grow: less than 1 MiB is free there.
- Migration `0024_preferences.sql`; if another branch takes the number first, this one is renumbered at the merge.
- Tests first. Each check that is new is taken out once in a scratch copy, and the report names the test that fails then. No test gives a slow machine less than two seconds. Own Postgres container, `cargo -j 4 --locked`, `cargo fmt --check`, `clippy -D warnings`, and the tests of `message` and `pictures` once more under `ulimit -Sn 1024`.
- Pages: light and dark, phone, keyboard, screen reader; no redesign.
- Public repository: `192.0.2.x`, invented names, pictures that the tests make themselves.

## Built at the same time as snapshots, Bedrock and updates

They have migrations 0021, 0022 and 0023. **Nothing here needs any of them**, so this can be built at once from `main`, and takes `main` in before its merge. In files that others touch too: add, do not move or reformat.

| File | Here | Snapshots | Bedrock | Updates | Task |
|---|---|---|---|---|---|
| `src/lib.rs` | modules | yes | yes | yes | 1, 2, 3 |
| `src/routes/mod.rs` | 4 routes in the table | yes | yes | yes | 1, 2, 3 |
| `src/routes/terminals.rs` | `end` also deletes the folder | yes | yes | yes | 3 |
| `src/routes/page.rs` | `write.js`: constant, `version()`, handler, route | – | – | perhaps | 4 |
| `src/agent.rs` | `put_file`; `call` takes bytes | yes | – | perhaps | 3 |
| `src/terminals.rs` | `Kind` is read; `socket()` | – | yes | yes | 2 |
| `static/terminal.html` | one script, one element | – | – | perhaps | 4 |
| `static/terminal.js` | open, close, keys, paste | yes | – | perhaps | 4 |
| `static/app.css` | the box, at the end | yes | perhaps | yes | 4 |
| `tests/access.rs`, `tests/bodies.rs` | lists of routes | yes | yes | yes | 1, 2, 3 |
| `tests/db.rs` | the way back from 0024 | yes | yes | yes | 1 |
| `web/e2e/page/tests.mjs` | its page | yes | yes | yes | 4, 5 |
| `.gitea/workflows/web.yml` | one step | – | – | yes | 6 |
| `web/README.md` | its sections | yes | yes | yes | 7 |

"Perhaps" was not decided in their plans when this was written. `tests/db.rs` goes back from the newest migration: whoever merges later makes it one test for each number, newest first, and the README says the same.

Files of its own: `src/{message,pictures,preferences}.rs`, `src/message/say.sh`, `src/routes/{message,preferences}.rs`, `static/write.js`, `tests/{message,pictures,preferences}.rs`, `web/e2e/writing/`.

## Interfaces

```sql
-- 0024_preferences.sql
-- What a person has chosen for the pages themselves. Without a row all is as at first.
CREATE TABLE preferences (
    user_id     uuid PRIMARY KEY REFERENCES users ON DELETE CASCADE,
    writing_box boolean NOT NULL DEFAULT false
);
```

**Going back to the version before**, as long as no later migration was applied, with the service stopped and `psql -v ON_ERROR_STOP=1`:

```sql
BEGIN;
DROP TABLE preferences;
DELETE FROM _sqlx_migrations WHERE version = 24;
COMMIT;
```

```rust
// message.rs
pub const MOST_TEXT: usize = 40_000;               // bytes, after `clean`
pub const MOST_PICTURES: usize = 6;
/// As section 3 of the spec says. `None` if nothing is left.
pub fn clean(text: &str) -> Option<Zeroizing<String>>;
/// Begins with `/` or `!`: only put in, whatever was asked for. Never with pictures before it,
/// since then it does not begin the message.
pub fn is_command(text: &str) -> bool;
pub enum Said { Sent, Put, Left, Draft, Asks, Elsewhere, Gone, Unknown, NoPicture }
/// Runs `say.sh`. `Err` if it is not known what happened, also for an answer that is no word of it.
pub async fn say(agent: &AgentClient, terminal: TerminalId, text: Option<&str>, pictures: &[Picture], send: bool)
    -> Result<Said, AgentError>;
/// One at a time for each terminal; the second gets `None` at once.
pub struct Speaking(…);
impl Speaking { pub fn take(&self, terminal: TerminalId) -> Option<Place>; }

// pictures.rs
pub const MOST: usize = 700 * 1024;
pub struct Picture { id: Uuid, kind: PictureKind } // `Display` and serde: "<uuid>.png", "<uuid>.jpg"; parsed strictly
pub enum PictureKind { Png, Jpeg }                 // of(&[u8]) by the first bytes
impl Picture { fn path(&self, terminal: TerminalId) -> String; }
pub async fn put(agent: &AgentClient, terminal: TerminalId, bytes: Bytes) -> Result<Picture, Problem>;
/// Best effort; an error is logged without a path.
pub async fn forget(agent: &AgentClient, terminal: TerminalId);

// agent.rs
/// `dir` must be there. Replaces what has the name.
pub async fn put_file(&self, dir: &str, name: &str, owner: (u32, u32), bytes: Bytes) -> Result<(), AgentError>;
```

| Route | Access | Body, answer |
|---|---|---|
| `GET /api/me/preferences` | signed in | `{"writing_box": false}` |
| `PUT /api/me/preferences` | signed in | the fields to change; unknown ones 400; the whole back |
| `POST /api/systems/{id}/terminals/{terminal}/pictures` | owner, `object`, `body_limit` 700 KiB | the bytes; 201 `{"picture": "<uuid>.png"}`; 413; 415 for other kinds; 507 if the disk is full; 502, 503 as at terminals |
| `POST /api/systems/{id}/terminals/{terminal}/message` | owner, `object`, `body_limit` 256 KiB (`SET_UP_BODY`: JSON can make six bytes of one) | `{"text", "pictures": [], "send": true}` → 200 `{"said": "sent"}`, one of the nine words. 400 for empty, too long or too many; 409 while another one is under way; 502, 503 as at terminals; 504 if it is not known |

200 also for `asks`, `draft` and so on: the request was carried out, and the page has a sentence for each word. All answers are `no-store`, as for `/api`.

### The script

`src/message/say.sh`, run as `sh -c <script> say <terminal> send|put`. It was run in this form on 2026-12-26 with Claude Code 2.1.346: 40 cases, all as the spec says. A change to it needs task 6's check.

```sh
# Puts a message into the prompt of a terminal of Claude and, if $2 is "send",
# presses Enter. It presses nothing else, ever. The answer is one word:
#
# sent     Claude Code has taken it
# put      it stands in the prompt, as asked
# left     it may stand in the prompt, and nothing was pressed or it was not taken
# draft    somebody has typed something there: nothing was done
# asks     Claude Code asks something, or shows a menu: nothing was done
# elsewhere, gone, unknown, no-picture: nothing was done
#
# $1 is the terminal. TRIPLE_C_PICTURES are paths, one in each line.
export LC_ALL=C.UTF-8
text=$TRIPLE_C_TEXT
pictures=$TRIPLE_C_PICTURES
unset TRIPLE_C_TEXT TRIPLE_C_PICTURES
id=$1
how=$2
faint=$(printf '\033[')
end() {
    echo "$1"
    exit 0
}
t() { timeout -s KILL 2 tmux -L "triple-c-$id" "$@" 2> /dev/null; }
# Claude Code draws a space that does not break after its sign.
rows() { t capture-pane -p -t "$pane" "$@" | sed 's/\xc2\xa0/ /g'; }

# How Claude Code is, by its own word.
state() {
    timeout -k 1 5 claude agents --json 2> /dev/null < /dev/null |
        jq -r --argjson pid "$pid" '[.[] | select(.pid == $pid)][0].status // "none"'
}
is_free() { case $(state) in idle | busy) ;; *) return 1 ;; esac; }

# The row with the cursor, and its column.
look() {
    at=$(t display-message -p -t "$pane" '#{cursor_x} #{cursor_y}') && [ -n "$at" ] || return 1
    column=${at% *}
    row=${at#* }
    line=$(rows -S "$row" -E "$row")
}
# Nothing is typed: the sign alone, or with a hint, which is faint.
is_empty() {
    look && [ "$column" = 2 ] || return 1
    case $(rows -S "$((row + 1))" -E "$((row + 1))") in '──'*) ;; *) return 1 ;; esac
    case $line in
    '❯' | '❯ ') ;;
    '❯ '*) case $(rows -e -S "$row" -E "$row") in *"${faint}2m"* | *"${faint}0;2m"*) ;; *) return 1 ;; esac ;;
    *) return 1 ;;
    esac
}
paste() { printf '%s' "$1" | t load-buffer -b triple-c - && t paste-buffer -p -r -d -b triple-c -t "$pane"; }
# Waits until $1 is so, for $2 tenths of a second.
wait_for() {
    left=$2
    until $1; do
        left=$((left - 1))
        [ "$left" -gt 0 ] || return 1
        sleep 0.1
    done
}
# The prompt, from the last sign to the cursor, has all pictures and nothing after them.
has_pictures() {
    look || return 1
    case $line in *']' | *'] ') ;; *) return 1 ;; esac
    rows -S 0 -E "$row" | awk '/^❯ / { all = "" } { all = all " " $0 } END { print gsub(/\[Image #[0-9]+\]/, "", all) }' |
        grep -qx "$count"
}
# What stands before the cursor is what was pasted, or its end, or stands for it. A row
# of the prompt begins with the sign or two spaces; an answer to a question does not
# look like that, as it has a number.
has_text() {
    look && [ "$column" -ge 2 ] && jq -en --arg line "$line" --arg text "$text" '
        def plain: gsub("[^A-Za-z0-9]"; "");
        ($line | sub("\\s+$"; "")) as $seen
        | ($text | gsub("\t"; "    ") | sub("^\\s+"; "") | sub("\\s+$"; "")) as $all
        | if $seen | startswith("❯ ") then
            ($seen[2:] | sub("^(\\[Image #[0-9]+\\] ?)+"; "") | sub("^\\s+"; "")) as $rest
            | $rest != "" and (
                ($rest | test("^\\[Pasted text #[0-9]+( \\+[0-9]+ lines)?\\]$"))
                or ($all | startswith($rest))
                or (($rest | test("[^ -~]")) and (($rest | plain) as $r | $all | plain | startswith($r))))
          elif $seen | startswith("  ") then
            $seen[2:] as $rest
            | $rest != "" and (
                ($all | endswith($rest))
                or (($rest | test("[^ -~]")) and (($rest | plain) as $r | $all | plain | endswith($r))))
          else false end' > /dev/null
}
is_taken() { is_empty || [ "$(state)" = waiting ]; }

# The first pane is the one that the terminal was opened with.
first=$(t list-panes -s -F '#{pane_id} #{pane_pid} #{pane_current_command}' | head -n 1)
[ -n "$first" ] || end gone
pane=${first%% *}
first=${first#* }
pid=${first%% *}
[ "${first#* }" = claude ] || end elsewhere
case $(state) in
idle | busy) ;;
waiting) end asks ;;
*) end unknown ;;
esac
is_empty || end draft

if [ -n "$pictures" ]; then
    count=0
    while IFS= read -r path; do
        [ -f "$path" ] && [ -r "$path" ] || end no-picture
        count=$((count + 1))
    done << EOF
$pictures
EOF
    paste "$pictures" || end left
    wait_for has_pictures 100 || end left
fi
if [ -n "$text" ]; then
    [ -z "$pictures" ] || text=" $text"
    is_free || end left
    paste "$text" || end left
    wait_for has_text 30 || end left
fi
[ "$how" = send ] || end put
# A question can have come meanwhile. It would not get this Enter, since the message
# stands in the prompt, but the person should answer it first.
is_free || end left
t send-keys -t "$pane" Enter || end left
wait_for is_taken 30 || end left
end sent
```

`faint` is the beginning of an escape sequence: `ESC [ 2 m` is what tmux writes for faint. `$first`, `$pane` and `$pid` come from tmux, never from the request.

## Review focus

1. **Can anything be approved, answered, chosen or run by mistake?** Go through the script line by line with a question, choices, a menu, a plan, a first question at the start, a shell after Claude's end, and each of them coming between any two lines.
2. **Can Enter be pressed twice**, or by anything but the last step? Also if the request is cut off, sent again, or two tabs send at once.
3. **Can text get out of the brackets?** `ESC[201~`, C1 controls, a lone carriage return, `U+2028`.
4. **Is "not known" ever shown as sent, or as not sent?** Time limits of the service, of the exec, of each tmux call; the sum of the script's waits is less than the service's limit (task 2).
5. **Where can text or a path be read by somebody else?** Arguments, logs, `Debug`, the tmux buffer, `/tmp`.
6. **Can a request write outside the folder**, or make one user's picture land in another's system?
7. **Does the terminal still do what it did?** Paste of text, Ctrl+C, right click, phone, a system whose agent is old.
8. **Can the person lose what they wrote?** Each failure, a session that ended, a page that is reloaded.

## Tasks

1 first. Then 2 and 3 in either order; 4 needs 1 and 2; 5 needs 3 and 4; 6 needs 2 and 3; 7 is the last. After task 4 it is useful already.

### 1. [ ] What a person has chosen for the pages

**Files:** `migrations/0024_preferences.sql`, `src/preferences.rs`, `src/routes/preferences.rs`, `src/routes/mod.rs`, `src/lib.rs`, `tests/preferences.rs`, `tests/db.rs`, `tests/access.rs`.

`PUT` is one `INSERT … ON CONFLICT DO UPDATE` that keeps fields which are not in the body. No entry in the activity log. API tokens may not use it.

- `without_a_choice_the_box_is_closed`.
- `a_choice_is_kept_for_the_person_and_nobody_else`: two users, two sessions of one of them.
- `a_field_that_is_not_known_is_refused`: 400, and nothing changed.
- `db.rs`, `the_way_back_from_0024`: the README's SQL runs on a database with rows, and the migration can be applied again.

### 2. [ ] The message

**Files:** `src/message.rs`, `src/message/say.sh`, `src/routes/message.rs`, `src/routes/mod.rs`, `src/lib.rs`, `tests/message.rs`, `tests/access.rs`, `tests/bodies.rs`, `tests/terminal_log.rs`.

The handler: owner (404 for others), the system is connected, `clean`, limits, the terminal is there and of kind `Claude` (`terminals::find`; else `elsewhere` without running the script), a place in `Speaking`, `say`, the use of session and system. `activity_limit.change` as for `create`.

**Time.** The script's waits are at most 10 + 3 + 3 s, and each call to tmux and Claude Code has its own limit. The exec gets 40 s, not the 20 of `COMMAND_TIMEOUT`: if it is over, the answer is 504 "not known". The place in `Speaking` is kept until the exec has ended or its time is over, also if the browser is gone: the handler runs in its own task, as others here that must end.

Tests with a fake agent that plays `exec` (`tests/common/`):

- `text_is_cleaned`: a table. `"a\r\nb"`, `"\u{1b}[201~x"` becomes `"[201~x"`, a tab stays, `U+0085` and `U+009B` go, blanks at the end go, `"C:\\"` gets a blank, only blanks are `None`, `U+2028` and `U+2029` become line ends. An emoji of several characters (`U+200D`, `U+FE0F`) stays whole: `backends::is_unseen` is not for this text.
- `the_text_is_only_in_the_environment`: the fake's `cmd` has the script, `say`, the ID and `send`, and nothing of the text.
- `a_command_is_only_put_in`: `/clear`, `!ls` and ` /clear` go with `put`, although `send` is true. `/etc/hosts is wrong` too. With a picture `send` stays.
- `each_word_of_the_script_is_passed_on`, and `another_word_is_not_known`: `""`, `"sent\nleft"`, `"SENT"`, 1 KiB, a failed exit: 504.
- `two_at_once_for_one_terminal`: the second is 409, and the fake saw one exec. Another terminal is not held up.
- `a_browser_that_leaves_does_not_free_the_terminal`: cut off, then a second message while the first runs: 409.
- `a_shell_gets_no_message`: kind `bash` and `setup`: `elsewhere`, no exec with the script.
- `others_find_no_terminal`: another user, an admin, no session: as `tests/access.rs` for `object`.
- `terminal_log.rs`: neither text nor picture is in a log at any level, for each of the nine words and each failure.
- The script itself, run in the test with a fake `tmux`, `claude` and `jq` first in `PATH`: skipped if `jq` is not there, but not in CI. For each word the calls of `tmux` in order: **`send-keys` is there only for `sent` and for a `left` after it, once, and nothing after it but looks.** With `claude` that answers `idle` first and `waiting` later: no `send-keys`.

### 3. [ ] Pictures into the system

**Files:** `src/pictures.rs`, `src/agent.rs`, `src/routes/message.rs`, `src/routes/terminals.rs`, `src/routes/mod.rs`, `tests/pictures.rs`, `tests/agent.rs`, `tests/access.rs`, `tests/bodies.rs`.

`call` takes `Bytes` and a content type in place of a `String`; what exists passes what it did. `put_file` puts `dir` and `name` into the query with `url::form_urlencoded`, mode `600`.

`put`: the kind by the first bytes (`89 50 4E 47 0D 0A 1A 0A`, `FF D8 FF`), one of the terminal's own kind `Claude`, then one command as `claude` that makes room and says its IDs, and then `put_file`:

```sh
umask 077; d=/tmp/triple-c-pictures; mkdir -p "$d/$1" && [ ! -L "$d" ] && [ ! -L "$d/$1" ] && [ -O "$d/$1" ] || exit 1
find "$d" -mindepth 2 -maxdepth 2 -type f -mmin +1440 -delete
find "$d" -mindepth 2 -maxdepth 2 -type f -printf '%T@ %p\n' | sort -rn | tail -n +100 | cut -d' ' -f2- | tr '\n' '\0' | xargs -0r rm -f --
find "$d" -mindepth 1 -maxdepth 1 -type d ! -name "$1" -empty -delete
[ "$(df --output=avail -k "$d" | tail -n 1)" -gt 10240 ] || exit 3
echo "$(id -u) $(id -g)"
```

Exit 3 is 507. The agent writes as root, so whoever has the system could lead it elsewhere with a link in time; they are root there anyway (`sudo`), and it is their own system. An upload has a place of the bodies as any other (`MOST_OF_BODIES_PER_USER`), and the page sends one at a time.

`terminals::end` calls `forget` after the terminal has ended, in the background.

- `agent.rs`, `a_file_goes_as_it_is`: every byte value, 700 KiB; the query has the name encoded; 404 of an old agent is `Refused(404)`.
- `a_picture_gets_a_name_of_ours`: 201; the fake saw `/tmp/triple-c-pictures/<terminal>`, `<uuid>.png`, `600` and the IDs that the command said.
- `only_pictures_are_taken`: a GIF, SVG, HTML, a PNG's first 7 bytes, nothing: 415, and no call to the agent.
- `one_that_is_too_large`: 700 KiB is good, one byte more is 413.
- `a_name_is_parsed_strictly`: `../x.png`, `<uuid>.png/`, `<uuid>.PNG`, `<uuid>.svg`, a line end: 400 at `message`.
- `what_is_old_goes`: the command, run on a real folder of the test: 101 files, some older than a day, one with a line end in its name; a link in place of the folder is refused.
- `a_full_disk_says_so`, `an_agent_without_files_says_so`.
- `ending_a_terminal_forgets_its_pictures`, also if the system does not answer: ending works all the same.

### 4. [ ] The box

**Files:** `static/write.js` (new), `static/terminal.{html,js}`, `static/app.css`, `src/routes/page.rs`, `tests/page.rs`, `web/e2e/page/tests.mjs`.

`openTerminal` calls `addWriting(place, terminal)` for kind `claude`, as soon as `sayTerminal` has said the kind. It adds its `isTyped` to `drafts`, and gives back `open()`, `focus()` and `addPictures(files)`. `leave()` takes it away. The button **Write** has `aria-expanded` and `aria-controls`. Opening saves the preference in the background; if that fails, the box is open all the same.

`isForTerminal` gets Ctrl+Shift+Down. The field's `keydown` looks at `isComposing` and `keyCode === 229` first.

While a message is under way, Send says "Sending…", is not `disabled` but ignores presses, so that the focus stays, and the field is `readonly`. A 401 does what other requests do (`signedOut`), and the text stays.

- `a_box_is_there_only_for_claude`.
- `enter_makes_a_line_and_only_ctrl_enter_sends`: Enter, Shift+Enter, Enter within a composition: no request. Ctrl+Enter and Meta+Enter: one request each, also if pressed twice quickly.
- `the_box_empties_only_when_it_was_sent_or_put`: each word, with its sentence in `role="status"`; 409, 502, 504, no network: the text stays.
- `the_box_is_there_on_the_next_page`: opened, loaded again: open. With another user: closed.
- `leaving_with_text_asks_first`; signing out and in again keeps the text.
- `keys_between_terminal_and_box`: Ctrl+Shift+Down, Esc, Tab goes on to Send.
- `the_terminal_keeps_its_rows`: 320 × 568 and 1280 × 720; opening and closing changes `resize` once each, not in a loop; the last row is seen.
- Light, dark, axe as the other pages have it.

### 5. [ ] Pictures in the box

**Files:** `static/write.js`, `static/terminal.js`, `static/app.css`, `web/e2e/page/tests.mjs`.

`paste` on the field: if `clipboardData` has no `text/plain` and has files of kind `image/*`, they are added. The same listener on the terminal's element, in the capture phase; with text it does nothing, so xterm.js goes on as before. `dragover` and `drop` on both. `createImageBitmap(file, { imageOrientation: "from-image" })`, then the canvas as in the spec. Each picture is uploaded when it is added, one after the other, so that sending is quick. **Remove** takes it from the message only.

Send waits for uploads that are under way, and refuses while one has failed: "One picture did not arrive. Try again, or remove it."

- `a_pasted_picture_gets_into_the_message`: a PNG that the test draws; the request has the name that the upload gave.
- `text_wins_over_a_picture`: both in the clipboard: only text, in the field and in the terminal.
- `a_picture_in_the_terminal_opens_the_box`; text in the terminal is typed as before.
- `a_large_picture_gets_small`: 6000 × 4000 with noise: at most 700 KiB and 2000 pixels, JPEG. A small PNG stays PNG.
- `a_photo_loses_where_it_was_taken`: a JPEG with an Exif block of the test's own: the upload has none, and stands upright.
- `a_file_that_is_no_picture_is_refused`: a text file named `.png`: the sentence, no request.
- `a_seventh_is_refused`; `a_failed_one_can_be_sent_again_or_removed`.
- `no_policy_is_broken`: no `securitypolicyviolation` in any of these.
- Each picture has a name for a screen reader ("Picture 1, screenshot.png") and a button to remove it; after removing, the focus goes to the next one or the field.

### 6. [ ] Against the real Claude Code

**Files:** `web/e2e/writing/{run.sh,check.py}`, `.gitea/workflows/web.yml`. `api.py` of `web/e2e/reports` is used as it is, with two additions there: it writes down what each request for an answer had (kinds, texts, sizes of pictures), and `DO:ask` answers with `AskUserQuestion`.

Built like `web/e2e/reports/run.sh`: the sandbox image, `--memory 4g`, no network, a time limit, removed at the end, name `tcw-e2e-writing-…`. The check takes `say.sh` from the source and starts `claude` as the service does (own tmux server, `/etc/triple-c/tmux.conf`, `--settings`).

All cases of the spec's section 2, and:

- text: one line, wrapped, 38 columns, 12 rows, an empty line within, 40 lines, 20,000 characters, tab, emoji, Japanese in 38 columns, Hebrew, a backslash with its blank, blanks first; vim in both modes; `"tui": "fullscreen"`. `sent`, **and the API got exactly this text**.
- pictures: one, two with text, three and six in 38 columns, one of 9 MB: `sent`, and the API got as many pictures. A path that is missing: `no-picture`. A file that is none: `left`.
- nothing by mistake: a permission question (Bash with `touch`), choices, a plan, `/model`, the question at the first start in a folder: `asks` or `elsewhere`, the file of `touch` is not there, the screen is as before.
- **the race**: the same with a copy of the script in which the first look at `state` and `is_empty` is taken out: `left`, nothing approved, nothing answered, nothing chosen.
- a draft, also with the cursor at its beginning; shell mode after `!`: `draft`.
- while Claude works: two messages, both arrive, in order.
- after Claude has ended and in a shell: `elsewhere`; no terminal: `gone`.

The whole takes about a minute. If Claude Code in a new image looks different, this step is what says so.

### 7. [ ] README, and a look with real browsers

**Files:** `web/README.md`.

A section "Write to Claude in a box": the keys, that commands are only put in, what the sentences mean, pictures and their limits, that nothing of it is kept, and what to do if the box stops working after an update of Claude Code. The way back from 0024 at "Backups".

By hand, by the controller, in Chromium, Firefox and Safari as far as they are there: spell check marks a word; a screenshot by Ctrl+V in box and terminal; on a phone the keyboard leaves box and terminal to see, and the camera works. What could not be looked at is said in the pull request.
