# User guide

With the Triple-C web service you use Claude Code in a browser. It runs on a *system*: a Linux machine
that is yours alone, with a terminal, Git, Docker and the usual tools. The machine goes on when you
close the browser, and so does Claude.

This guide is for people who use the service. [For managers and admins](#for-managers-and-admins) says what
they do on the page. Setting the service up is another matter: see [Deploying the service](deploy.md). Some parts
appear only if whoever runs the service has set them up. In the examples the service is at `https://triple-c.example.com`.

- [The first quarter of an hour](#the-first-quarter-of-an-hour)
- [Terminals](#terminals)
- [Settings](#settings)
- [Files of a system](#files-of-a-system)
- [Programs with a web page, the editor and sign-ins](#programs-with-a-web-page-the-editor-and-sign-ins)
- [Stop, update, rebuild, delete: what is kept](#stop-update-rebuild-delete-what-is-kept)
- [Copy a project from the desktop app](#copy-a-project-from-the-desktop-app)
- [For managers and admins](#for-managers-and-admins)
- [If something does not work](#if-something-does-not-work)
- [What others can see](#what-others-can-see)

## The first quarter of an hour

### 1. Sign in

Open the address that you were given and press **Sign in**. You sign in with the account of your
organisation, and there is no password for this service alone. Then you see the page **Systems**.

You are signed out after 12 hours without use, and at the latest after a day, unless whoever runs the
service has set another limit. Your terminals go on all the same.

### 2. Create a system

Press **Create your first system**, or later **New system**.

![The form for a new system, with its name, its size and what you have left](pictures/new-system.png)

1. **Name**: what you want to call it, such as `shop`.
2. **Size**: processor cores, memory and disk. **You cannot change it later.** "What you have left" says
   how much you may still use. For the editor in the browser take 4 GB of memory at least, better 8.
3. **Backend**: which service answers Claude's questions. It is only there if there is a choice. If you have an
   account at Claude, leave it as it is.
4. **Secrets (optional)** and **Repositories and set-up (optional)** can wait.
5. Press **Create system**.

It usually takes 2 to 3 minutes. You can close the page meanwhile. If the system is at AWS, the page says
that it costs money for as long as it is on.

One system is enough for several projects: each gets a folder in `/workspace`. Take a second one to keep
things apart, for example for a customer's secrets.

### 3. Open a terminal and start Claude

Once the system says "Running", press **New terminal**. Choose **Claude Code** and press **Create terminal**. The
terminal opens in a tab of its own, and Claude starts in it.

![The form for a new terminal, with Claude Code or a shell, and the permission mode](pictures/new-terminal.png)

### 4. Sign in to Claude

You do this once for each system. You can skip it if you use a backend, or if a key for Claude is among your secrets.

1. Claude asks how you want to sign in. Choose your account.
2. Claude wants to open a page. As the system has no browser, your page offers it to you: "A program in … on … wants to
   open a page of …". Look at the host, and press **Open**.
3. Sign in there. What happens then depends on your browser:
   - **With the browser extension** you are done. The small window closes, and Claude goes on.
   - **Without it** the browser ends at a page that it cannot open, at `localhost`. That is as it should be. Copy the whole
     address of that page, go back to the terminal, press **Finish a sign-in**, paste the address and press **Finish the sign-in**.
   - If the page shows a code instead, copy it and paste it into the terminal.

![An offer above a terminal: a program wants to open a page, with the buttons Open and Dismiss](pictures/offer.png)

If your service offers the extension, the menu under your name has **Get the browser extension**. It is for
Chrome, Edge and Firefox on a computer. If you use several services, add each of them in it: press its icon, then **Change or add a service**.

### 5. Get a repository

For a public one, tell Claude, or open a terminal with **Shell**:

```sh
cd /workspace
git clone https://git.example.com/dev/shop.git
```

For a private one the system needs access to Git first: see [Git and SSH](#git-and-ssh). A new system can also
clone repositories by itself: open **Repositories and set-up (optional)** in its form, press **Add a
repository**, and choose the access under **Secrets (optional)**. With a **Set-up script (optional)** it installs
what you always need. Both run in a terminal called "Setup", where you can watch.

Keep your work in `/workspace` or in your home folder. Those two outlast a [rebuild](#stop-update-rebuild-delete-what-is-kept).

### 6. Leave, and come back

Close the tab whenever you like. Claude goes on working. Later, or on another computer, open the service again: the page
**Systems** lists your terminals, and a click takes you back into one. The overview above them says which Claude waits for you.

![The page Systems: an overview of the terminals with Claude, and a system with its buttons](pictures/systems.png)

| It says | Claude |
|---|---|
| **Needs you** | asks something, or wants to be allowed to do something |
| **Failed** | broke off, for example at a limit of your account |
| **Done** | is done, and you have not looked yet |
| **Working** | works |
| **Ready** | waits for your next message |

## Terminals

There are two kinds. **Claude Code** runs Claude and ends with it. **Shell** is an ordinary command line, for
example for a server that you want to watch. A system can have 20 terminals.

A terminal goes on until you end it in the terminal: type `/exit` in Claude, or `exit` in a shell. Closing the
tab only detaches you. When you come back you see what is on the screen now. Lines that scrolled away
while you were not there are not shown, so let long outputs go to a file.

Each terminal has a tab. If you want two next to each other, drag one out into a window of its own. A terminal
can be open in several places at once, also on your phone.

### Keys

On a Mac, take Cmd instead of Ctrl to copy, to paste and to send.

| You want to | Do this |
|---|---|
| make a new line in a message to Claude | Shift+Enter or Alt+Enter. If neither works, type `\` and then Enter |
| copy | mark the text with the mouse, then Ctrl+C or Ctrl+Shift+C |
| copy while a program uses the mouse, as Claude can | mark it: it is copied when you let go, and the page says "Copied … characters." |
| mark text past such a program | hold Shift while you drag, or Option on a Mac |
| paste | Ctrl+V |
| stop what runs in a shell | Ctrl+C, with nothing marked |
| get from the terminal to the buttons above it | Ctrl+Shift+Up |
| get into the box for writing | Ctrl+Shift+Down |

### On a phone or a tablet

- **Scroll** with one finger, up or down in the terminal. In a shell that shows the lines that have scrolled away, and in Claude its
  conversation. In a program such as `less` a finger does nothing useful, and neither does the wheel of a mouse: use **Page up** and **Page down** there.
  When the page was loaded again, the lines from before are gone. A phone also does that by itself to a page that was
  in the background for a while.
- **Zoom** with two fingers.
- **The row under the terminal** has the keys that a phone lacks: the arrows, Enter, Esc, Tab, Shift+Tab, Ctrl+C, Page up and
  Page down. Move the row sideways for those that do not fit. Hold an arrow to repeat it.
- **Answer a menu**, as at the first start of Claude, with ↑, ↓ and **Enter**. The keyboard can stay closed.
- **Type:** tap the terminal, and the keyboard opens. For a long message [the box](#write-in-a-box) is better.

### Write in a box

A long message is easier to write in a box. Press **Write** above a terminal with Claude.

![A terminal with Claude, and below it the box for writing, with the buttons Send, Dictate and Add pictures](pictures/terminal.png)

- Enter makes a new line. **Send**, or Ctrl+Enter, sends the message. Esc takes you back to the terminal.
- What begins with `/` or `!` is a command. It is only put into the terminal, and you press Enter there yourself.
- What you have not sent is not saved.
- **Spelling:** your browser checks it, and marks what it does not know. Turn that off with **Spell check in the writing
  box** in the [settings](#settings-of-your-account). Some browsers can send the text to their maker for a better check. That is a setting of
  the browser.

### Pictures

Paste a picture into the box, or press **Add pictures**. Six fit into one message. The page makes large ones
smaller and takes out where a photo was taken. Claude gets the picture as a file on your system.

### Dictation

If an admin allows it, the box has **Dictate**. Press it, or Ctrl+Shift+. (full stop), speak for up to two minutes,
and press **Stop**. The text stands in the box then. Read it and correct it: it is never sent by itself. **Discard** throws a
recording away. The sound goes to the service, is not kept, and is
[written down there](../README.md#dictation), not at another company.

### Reading aloud

Choose **Reading aloud** in the menu under your name. There are two things, and both are off or silent until you want them:

- **Read the last answer** above a terminal reads what Claude said last. Press **Stop** to end it. The keys
  are Ctrl+Shift+, (comma).
- **Announcements** say when a Claude needs you, is done or has failed, but never what it said. Press **Switch on for
  this device**.

Under **Voice** you choose who speaks. A voice of your device is there at once. If an admin has set up other voices, the
page says for each where your text goes. Code and tables are left out. [More about it](../README.md#reading-aloud)

### Call Claude

You can talk with Claude as on the phone, at a computer or [on a phone](#call-claude-from-a-phone). You need:

- **A Claude account** with which you have signed in to Claude in that terminal. Calls do not work with an API key, with Bedrock or with another
  backend. There is no button **Call** then, or Claude says so in the terminal.
- **An admin** who has allowed voice calls. Without that there is no button either.
- **A microphone**, and best headphones. Without them it mostly works too, but Claude may hear itself.

This is how it goes:

1. Press **Call** above the terminal. The first time on a system the page offers to install the sound there. That mostly takes a minute, and you can go on working.
2. Allow the microphone, if the browser asks.
3. The page types `/voice call` into the terminal for you and presses Enter. Claude picks up, and you can talk.

The page presses Enter only if Claude waits at an empty prompt. If something is typed there, or Claude asks something, the page types nothing. While Claude works, it
types the command and leaves Enter to you. If you or the project have a command or skill named `voice`, that would get the call, so nothing is typed either. The bar says each time what to do. If Claude says that it cannot call, the bar says that too.

The bar at the top says all the time whether the microphone is on, muted or off, and the tab has a dot in its title. **Claude is not in the call yet** stands below that until Claude hears you. **Mute** switches it to silence, and you still hear Claude.
You can go to other terminals and parts of the page meanwhile, and answer Claude's questions in the terminal. The call goes on.

**To end it** press **End** in the bar. It ends too if you close the page, sign out, or end the terminal, and Claude can end it. The microphone closes at once.

Good to know:

- While the microphone is on, **every program on that system can listen**, also other agents. The bar says how many do.
- **Files wait for your voice.** Uploads, downloads and copies of that system go on during a call, but slowly. They get faster again after it.
- You cannot dictate or have something read aloud during a call.
- Do not type into that terminal while the call begins, on another device either: for less than a second it takes nothing in. What is typed then is lost, and a paste can be cut, with the rest of it sent line by line.
- You have one call at a time. If you call from another device, the call goes on there.
- If the connection breaks off, the page tries again for half a minute. After a longer sleep of the computer the call is over: press **Call** again.
- The bar names the Claude that you talk with. If one in another terminal was in a call already, it is that one: end the call there first to call another.

#### Call Claude from a phone

It goes as at a computer, with these differences:

- **Keep the page in front.** If you lock the phone, or change to another app or tab, the microphone goes off at once. The same happens if somebody phones you and the page gets no sound any more, or if you take off the earphones that you talk into.
- **Press Go on when you are back.** For half a minute Claude stays in the call and hears nothing. Later, **Go on** calls again. The microphone never goes on by itself.
- **The screen stays on** during a call. If the phone does not allow that, as with a low battery, the bar says so: then touch the page now and then.
- **Use earphones** if Claude interrupts itself. Without them the loudspeaker is right beside the microphone, and not every phone keeps the two apart.
- **Data:** an hour takes about 350 MB. At a computer it is twice that.
- If something has to be done in the terminal, the keys below it have **Enter**. The keyboard does not come up by itself.

### Continue a conversation

If a terminal has ended, its conversation is still on the system. Press **Continue a conversation** and choose one. It opens
in a new terminal, in the folder where it was.

![The list of earlier conversations on a system, with their folders and ages](pictures/continue.png)

The list has the last 50. Type `/resume` in Claude to find older ones. Claude Code itself deletes conversations
that were not used for 30 days.

### Notifications

Your device can tell you when Claude needs you, also while the page is closed. Go to **Settings** > **This device**, choose
**An agent needs you**, **An agent is done** or both, and press **Turn on notifications**. **Send a test** shows whether it works. Do this on each device,
for up to 10 of them.

Notifications can be on a locked screen. Turn **Names in notifications** off if nobody is to read there what your systems and terminals are called.

### Install it as an app

- **Chrome or Edge:** press the button for installing in the address bar.
- **iPhone or iPad:** press Share, then "Add to Home Screen". Notifications work there only in the installed app.

In the app, on a small screen, a terminal opens in the same window. **All systems** takes you back.

## Settings

### Settings of your account

Choose **Settings** in the menu under your name. They count for all your systems. **What you change is saved by itself, and
counts for terminals that you open afterwards.** Something that an admin has fixed says so and cannot be changed.

![The settings of an account, with what Claude may do and the instructions](pictures/settings.png)

| Part | What is in it |
|---|---|
| **What Claude may do** | the permission mode: see below |
| **Instructions** | what each Claude of yours is told at the start, such as "Answer in short sentences" |
| **Options of Claude Code** | how its screen looks, how long it thinks (**Effort**), and more |
| **Git and time** | the name and the email address in your commits, and your time zone |
| **Shared memory** | whether your agents may read and write [notes for each other](../README.md#shared-memory) |
| **Web ports** | whether [programs on your systems](#programs-with-a-web-page) can have an address |
| **When updates are installed** | on which days and at what time |

The same settings are on the page of each system, under **Claude Code**. What is set there counts more.

### Permission mode

It says what Claude may do without asking you. You choose it in the settings, and for one terminal when you create it.

| Mode | Claude |
|---|---|
| **Plan** | reads and makes a plan, and changes nothing |
| **Don't ask** | does not ask. What it would have to ask about is refused |
| **Manual** | asks before it changes something or runs a command |
| **Accept edits** | changes files without asking, and asks before most commands |
| **Auto** | decides by itself what needs no question |
| **Bypass** | never asks |

A system is a machine of its own, so a mistake there does not reach your computer. **But Claude can use
all that you give to the system**: a token for Git with write access can also delete a branch. Give it no
more than it needs.

### Settings of a system

Press **Settings** at a system. Its page has, from the top: how it is, its backend, Claude Code, its secrets, repositories
and set-up, updates, snapshots, and at the end what cannot be undone.

### Backends

A backend is the service that Claude Code asks. Without one it is Claude with your own login. **Backends** in the menu
under your name lists those that you can use: your own, those of your team, and those for everybody.

To add one of your own, press **Add a backend** and choose Ollama Cloud, Ollama, a LiteLLM server or Amazon Bedrock. Enter its
address, the model and the key. Then choose it at a system under **Backend** and press **Save backend**. You can also choose another one
for a single terminal.

Whoever runs a backend can read what you and Claude send to it, code too. If the backend is a computer that sleeps, the page
wakes it up before Claude starts, or you press **Wake up**. [More about backends](../README.md#backends-ollama-litellm-and-amazon-bedrock)

### Variables and secrets

Choose **Variables and secrets** in the menu. Here you keep what your programs need to know: variables, a key for
Claude, access to Git, SSH keys.

![The page Variables and secrets, with one variable of one's own](pictures/variables.png)

1. Press **Add one** and choose what it is.
2. Enter it. **The value is hidden afterwards, also from you.** Keep the original where you keep your passwords. Only tick
   **Its value can be seen here** for what is no secret.
3. Tick **On all my systems**, or choose it later at each system under **Secrets**, and press **Save secrets** there.
4. **Open a new terminal.** Those that are open keep the old values.

**Paste several variables** takes the lines of a `.env` file and shows what it understood before it saves anything.

What your team or an admin shares with you is listed under "Shared with you". You choose at each system whether it gets it.

### Git and SSH

**For `https` addresses**, add a secret of the type **Git access**: the host, such as `git.example.com`, your user name, and an access
token. Make the token on your Git server, with access only to the repositories that you need. `git clone`, `git pull` and `git push` then work by themselves.

**For `git@` addresses and for servers**, add an **SSH key**:

1. Leave it at **Make a new key (recommended)**.
2. Under **For these hosts** enter where it is good for, such as `git.example.com`.
3. Press **Copy public key**, and add it at your Git server or in `~/.ssh/authorized_keys` of the other server.
4. Open a new terminal and try it: `ssh -T git@git.example.com`.

The private half stays with the service and your systems, and nobody can look it up on the page. To use a key that you
have already, choose **Use one that I have**. [More about SSH keys](../README.md#ssh-keys)

## Files of a system

Press **Files** at a system, or beside a terminal (on a phone it is the sign of a folder). It opens your folder `/workspace`. **Workspace** and
**Home** lead to the two places where your files are kept, and the names above the list lead back up, as far as the top folder of the whole system. Nobody else sees your files here.

- **Open a folder** with a click. A click on a file, or **...** beside anything, shows what you can do with it: view, download, or give it another name.
- With the keyboard: the arrow keys go through the list, Enter opens, and F2 changes the name.
- **Back**, the browser's or the phone's, leads to the folder before, and from the first one out of the files. If a menu or a question is open, it closes that first.
- The list does not change by itself. Press **Refresh** to see what has come since.
- Texts of up to 1 MB and pictures of up to 5 MB and 50 million pixels can be looked at here. Download the others.
- If a name, or the one that a link leads to, looks as if there were a password or a key in the file, you are asked once before it is shown or downloaded.
- You can upload, make folders and change names in `/workspace`, in your home folder and in `/tmp`. Elsewhere you can only look.
- Deleting is not possible here. Use a terminal for that.
- On a very narrow screen there may be no room for **Files** beside a terminal. It is always at the system.
- The system has to run. If it is off, the page says so, and has the button to start it.

### Beside a terminal

On a wide screen, **Files** above a terminal opens the list beside it, and the terminal gets a little narrower. **Close** puts it away.

- **Put the path into the terminal** is there after an upload, and under **...** at each file and folder. The path is typed where the
  cursor is, with quotes if it needs them and without Enter: so you can name a file to Claude or in a command. After an upload only the
  paths are put there that you have not put there yet. While the box **Write** is open, the path goes into your message.
- Drop files on the list to upload them. A picture that you drop on Claude's terminal goes into a message to Claude, as before.
- Uploads go on while the list is closed, and the button says so. It also says when all is done, or that a file is
  missing after you have loaded the page again. If you leave the terminal, you are asked first.
- **In a tab of its own** opens the page with the files, where uploads go on whatever you do in the terminal. Those that you have begun
  beside the terminal go on there, and only there you see them.
- On a narrow screen, or if the text is made much larger, **Files** opens that page at once.

### Upload

Press **Upload files**, or drop files on the page. On a phone you can choose from your pictures and files.

- **Keep the page open until all is there.** On a phone keep the screen on too: the page asks for that by itself, but not every phone allows it.
- If your network is away, it goes on by itself. If the page was closed, it says which files are missing, also those that had not begun. Press **Choose them again** and choose the same
  files, all at once if you like. Within a day each goes on where it was.
- On a phone the files are shown in place of the terminal, so **going back to the terminal ends an upload**. You are asked before. On a computer they are beside it, or in a tab of their own.
- If you press **Cancel** when a file has just arrived, the page says that it was uploaded already. The file is there then.
- **If a file is there already, you are asked**, with the size and the time of both: *Replace*, *Keep both* or *Skip*. Nothing is replaced without that.
- What takes the place of a file is a new file: a program that has the old one open, such as one that writes a log, goes on writing into the old one, and
  those lines are lost.
- **Do not change a file while it is uploaded.** If you do, nothing of it is kept, and you are asked to choose it again.
- While you type in a terminal, an upload is slower on purpose, so that your keys stay quick.
- Once all is done, one line at the bottom says how many files were uploaded. **Show** has the whole list, and **Close** puts it away.
- Up to 200 files at once, and up to 4 GB each. A folder cannot be uploaded: pack it into one file, or use `scp` or `rsync`.
- While a file is on its way, a folder `.triple-c-uploads` can be there. It goes by itself. Leave it as it is.

### Download

- A file can have 16 GB, and you can have 2 downloads at once.
- **A file that changes while it is downloaded breaks off**, such as a log or a database that is in use. Make a copy in a terminal first, and download that. A
  backup or a `chown -R` over the file ends the download too.
- A download needs a connection of about 5 KB a second, and ends if your browser pauses it for more than a minute. Press *Resume* in the
  list of downloads of your browser: it goes on where it was, if the file is still the same and you are signed in.
- For systems at AWS what you download is traffic that somebody pays for.

**A folder** comes as one `.zip` file: press **...** beside it, then **Download as .zip**.

- It can have up to 50,000 files and folders with 4 GB together. If there is more, the page says what in it has the most:
  often that is `node_modules` or the like, and it is enough to download the folders beside it. If it is one large file, download that by itself.
- If there may be a password or a key in some of its files, you see how many there are and which, and choose whether they are left out. Only their names and
  folders are looked at, such as `.env`, `server.pem` or all in `.ssh`: a password in a file with another name is not noticed.
- Links are not followed. What is not in the zip, such as links and what you may not read, is named in the list
  `What is not in this zip.txt` in it. It also says which files have another name there, since not every computer takes theirs, and which ones were
  changed while they were read.
- **If your browser says that the download failed, download it anew.** It cannot go on where it was, and what has come is not whole, or cannot be opened at all.

[More about the files of a system](../README.md#files-of-a-system)

## Programs with a web page, the editor and sign-ins

### Programs with a web page

If you start a web server on your system, you can open its page in your browser, and nobody else can.

1. Start it, for example `npm run dev`.
2. Go to **Systems** and open **Ports** at that system. It lists the ports where something listens.
3. Press **Give it an address**, and then **Open**.

The address stays until you press **Remove address**. **Copy address** takes it along to your phone, where you sign in once more. If
you have not used Triple-C for 12 hours, the address stops working until you sign in again.

A program inside a Docker container is only found if it shares the network of your terminals. Start it without `-p`:

```sh
docker run --network container:workspace IMAGE
```

### The editor

**Open editor** at a system shows VS Code in a new tab, with your files, a terminal and extensions.

- The first time it has to be installed on the system: press **Install the editor**. It downloads 224 MB. Tick **Install
  Claude's extension too** if you want to talk to Claude in the editor.
- It ends an hour after you have closed its last tab. Save your files, as in any editor.
- If its tab says that it is not connected, wait. **Do not reload it**, or you lose what is not saved.
- An extension can read all that is on the system. Install only what you trust.

[More about the editor](../README.md#the-editor)

### Sign-ins of other programs

Tools such as `gh` or `aws sso login` sign in through the browser too. It goes as [with Claude](#4-sign-in-to-claude): your page offers to open
the page, you press **Open**, and sign in.

- **Nothing opens by itself.** Any program on the system can ask for any page. Look at the host, and press **Dismiss** if you do not expect
  it. **Whole address** shows all of it.
- If you end at a page at `localhost` that cannot be opened, copy its address and press **Finish a sign-in**, at the system or in
  its terminal.
- Only finish a sign-in that you began. An address that somebody sends you could sign your program in to *their* account.

## Stop, update, rebuild, delete: what is kept

| | Files in `/workspace` and in your home folder, with Claude's login and conversations | Programs that you installed | Docker: containers, images, volumes | Terminals and what runs in them |
|---|---|---|---|---|
| Close the tab, lose the connection, sign out | kept | kept | kept | **go on** |
| The service itself restarts | kept | kept | kept | **go on** |
| **Stop**, then **Start** | kept | kept | kept, but containers stop | end |
| **Update now**, or an update at night | kept | kept, some newer | kept, but containers may stop | end |
| **Rebuild** | kept | **lost** | **lost** | end |
| **Go back** to a snapshot | **as they were then** | as they were then | as they were then | end |
| **Delete this system** | **lost** | **lost** | **lost** | end |

"Programs that you installed" are those from `apt` and other changes to the system. What a tool puts into
your home folder is a file there and is kept.

**None of this is a backup.** Push your work to your Git server. The service makes no copies of your files, and
snapshots are on the same storage as the system.

### Stop and start

Processor cores and memory count toward your limit only while a system runs, and its disk always. Press **Stop**, then **Stop it**. After a start open new terminals, and take up your
work with **Continue a conversation**. A system does not start by itself after its server was switched off.

### Updates

The service installs updates of Ubuntu, Docker and Claude Code in the systems that it made. By itself it does so only if an admin has set a time,
often at night. You choose another time under **Settings** > **When updates are installed**, if that is allowed.

- An update takes 2 to 3 minutes or longer, and **ends all terminals**.
- At the set time nothing is interrupted while you or Claude work, for 7 days at most. **What runs in
  the background of a shell is not noticed, and ends.**
- **Update now** at the system does not wait. **Snapshot first**, beside it, takes a [snapshot](#snapshots) that you can go back to.
- In an emergency an admin can order updates. Then every page says "Urgent updates" with the time. Save your work until then: all terminals end, and
  you get back in when it is done.

### Snapshots

A snapshot keeps your system as it is now, for example before Claude tries something bold.

![The part Snapshots at a system, with one snapshot and the button for going back to it](pictures/snapshots.png)

- Take one under **Settings** of the system > **Snapshots** with **Take a snapshot**. It takes seconds, and you can go on working.
- **Going back loses everything since then**, your files too. Push or copy what you want to keep first.
- You can only go back to the newest one. Delete newer ones first to go back further.
- What you have deleted from files since then is there again, also passwords.
- As long as there is a snapshot, the system cannot be rebuilt. Delete snapshots that you do not need any more.

### Rebuild

A rebuild gives your files a new machine. Do it if the system is broken, or if the page says that its image is old. Save first what is only in Docker, and
note what you have installed. Press **Rebuild** in the settings of the system.

A folder that Docker is to keep has to be under `/data/workspace`: `-v /data/workspace/db:/var/lib/db` is your folder `/workspace/db`.
`-v /workspace/db:…` is **not**, and is lost.

### Delete

**Delete this system** is at the end of its settings. Type its name and press **Delete for good**. Its files and its snapshots are gone then, and nobody can
bring them back.

### Systems at AWS

They cost money for every hour that they are on, so stop them when you leave. They have no snapshots, no rebuild and no
updates by the service. Update them yourself: `sudo apt-get update && sudo apt-get upgrade`. [More about them](../README.md#systems-at-aws)

## Copy a project from the desktop app

If you use Triple-C on your computer, you can bring the conversations of a project along, and go on with them here.

**What comes:** conversations, Claude's notes and plans, and your own skills, agents and commands. **What does not come:** your logins.

**The files of the project** come too: the app has a step for them, in which you choose. If it has none, update the app. If it says that
this service cannot take files, an administrator has switched that off: get them with Git, best before you copy.

1. Here: press **Copy a project here…** at a system that runs, and then **Copy the line**.
2. In the app: choose "Copy to Triple-C Web" in the menu of the project, and paste the line.
3. Choose there what to copy, and start. The page here shows how far it is.
4. Press **Show what came**, and then **Continue** at a conversation.

**Give the line to nobody.** Whoever has it can put something into your system. It is good for 10 minutes and works once. Did you copy it by
mistake? Press **Withdraw the code**.

Nothing in the system is overwritten. A folder whose name is there already is put beside it, such as `shop-desktop`.

After that there are two copies. Neither sees what you do in the other: use `git push` and `git pull` to bring work across.

**Take back** removes what came, for 30 days. A folder goes only if nothing in it was changed since. [More about copies](../README.md#copies-from-the-desktop-app)

## For managers and admins

### If you manage a team

A team is a group of people who share backends, variables and notes. You manage one if an admin has named a group of managers for it and you
are in that group. There is no page of its own for it: the team's things are among yours.

- **Backends**: under the name of the team you add, change and remove its backends. **Everybody who uses a backend can read its key** on
  their system. Take a key with a budget.
- **Variables and secrets**: the same for the team's variables, Git access and SSH keys. The names of variables have to end in `_TOKEN`, `_KEY`, `_PASSWORD` or
  the like. For others ask an admin.
- **Memory**: the notes that agents read. An agent only proposes one. A person reads it and presses **Publish**, since the agents of the whole team
  read it afterwards.

What you change reaches terminals that are opened afterwards. You do not see the systems, secrets or notes of
your members. If somebody leaves the team, change its keys: they may have read them.

### The page Admin

If you are an admin, **Admin** is at the top. Its parts, in their order:

| Part | What you do there |
|---|---|
| **Platforms** | say where systems run: a Proxmox or AWS. See what needs a look |
| **Teams** | make teams, and say who manages them |
| **Limits** | say how much people may have |
| **Backends** | add backends for everybody and for teams, and say who may use which |
| **Variables** | the same for variables and secrets |
| **Voice** | allow dictation, reading aloud and voice calls, and add voice services |
| **Memory** | see how many notes there are, not what they say |
| **Settings** | set how [Claude Code works](../README.md#settings-for-claude-code) for everybody, and who may use [the editor](../README.md#the-editor) |
| **All systems** | see all of them, stop, delete or forget one |
| **Updates** | see what waits, set the time, declare an emergency |
| **API tokens** | let programs such as Terraform manage some of this |

### People and groups

You do not add people here. Whoever is in the right group at your sign-in provider can sign in, and the groups are read **at each
sign-in**. Somebody who is new in a group signs out and in again.

To make a team, press **Make a team** under **Teams**, give it a name, and choose the **Group of its members** and, if you like, the **Group of its managers**. The list has the
groups that people had at their last sign-in. For another one choose "Another group …".

![The part Teams for admins, with a team, its groups and how many people are in it](pictures/teams.png)

If somebody leaves, take them out of the group at the provider, **and block them here**. Otherwise they keep their access until their session ends. There is no button
for blocking: it goes [through the API](../README.md#block-a-user). It stops their systems. The files stay until somebody deletes the systems.

### Limits

Everybody has 3 systems, 8 cores, 16 GB of memory, 200 GB of disk and 2 snapshots for each system at first. Under **Limits** you change that for everybody, for a group or for one
person. A limit for a person counts more than that of a group, and that more than the one for everybody.

![The part Limits for admins, with the limits for everybody](pictures/limits.png)

Whoever has more than a new limit keeps it, but gets nothing new. [More about limits](../README.md#what-each-user-may-have)

### Backends for a group

1. Under **Backends** add a backend for everybody or for a team. **Who may use it** at a backend lists the people.
2. To leave people no other choice, press **Show the rules** under "Only these backends". There you say for everybody, a group or one person which backends are
   allowed, and whether they may use backends, keys or a Claude login of their own.

This decides what the service gives to terminals. It is no lock: everybody is root on their own system and can enter a key of their own
there. [What the rules prevent](../README.md#only-these-backends)

### Platforms

**Add a platform** takes you through it. A new platform is closed. Add a size with **Add size**, press **Check**, put right what it finds, and
press **Open to users**. **Close** stops nothing: what is there goes on, and nothing new is made.
[Proxmox](../README.md#add-a-platform) and [AWS](../README.md#a-platform-at-aws) each have to be prepared first.

### Updates and emergencies

Nothing is installed by itself until you set a time under **Updates**. **Switch on** saves the time that the page proposes, and it counts for all systems from then on. You can forbid
other times with **Nobody can choose another time**. **Update a system that was off before anybody gets in** makes people wait a few
minutes after a start.

If a hole must be closed today, open **Declare an emergency**:

![The form for an emergency, with what people read and the minutes until it begins](pictures/emergency.png)

1. Write what people are to read. Everybody concerned sees it on every page.
2. Say in how many minutes it begins, from 5 to 1440, and for which systems.
3. Press **Declare it**.

Then all terminals end, whoever works, and nobody gets into a system before it is updated. One that fails stays closed. With **Let people in** you open a single one without the
updates. The emergency ends by itself once all are done, or with **End the emergency**. Systems at AWS are left out: stop them if they must not be used.
[All about updates](../README.md#updates-of-systems)

### The overviews

- **Platforms** says what needs a look: a platform that does not answer, a disk that is left over, a machine that no system has.
- **Updates** counts the systems that are up to date, that wait, and that need a restart or a rebuild.
- **All systems** says whose each one is and what it does. **Forget** is only for a system whose machine cannot be reached any more: the service then
  knows nothing of it, and the machine may still be there.

## If something does not work

| You see | Why | What to do |
|---|---|---|
| "Sign-in failed" | You are not in the right group, you are blocked, or the sign-in took too long | **Try again**. If it stays, ask an admin |
| "You are not signed in." | Your session has ended. Your terminals go on | Press **Sign in**: you come back to the same place |
| "No system can be created yet. An administrator has to set up a platform and a size first" | There is no open platform | Ask an admin |
| "It needs … , and you have … left" | You have reached your limit | Stop or delete a system, or ask an admin for more |
| A system says "Cannot be used" | Its creation, or something else that was done to it, failed | Read the reason on its page. A creation that failed can only be deleted and done again |
| "The system is not connected. Attaching again in … s." | The system starts, or its network is away | Wait a few minutes. If it stays, stop and start it |
| "Updates are installed in this system, and nobody gets in before that is done." | An update runs | Wait. The terminals from before have ended |
| "The connection is lost." | Your network, or the service | Wait, or press **Attach again**. Nothing is lost |
| "The service is full." | Too many connections at once | Close tabs that you do not need, and try again later |
| "This terminal is not there any more" | It has ended, for example because of a stop or an update | Open a new one, and press **Continue a conversation** |
| "Triple-C was updated, and this page is still the one from before" | A new version | Copy what you have typed, then press **Reload the page** |
| "That click came too soon, so nothing was done" | The page had only just changed. This protects you from clicking on something that you have not read | Click once more |
| "Claude asks something, or shows a menu. Answer it in the terminal first." | A message from the box would be taken for the answer | Answer in the terminal, then press **Send** again |
| "Something is already typed in Claude's prompt" | It would be mixed up with your message | Send it or delete it in the terminal |
| "It is not known whether this was sent" | The connection was lost in between | Look in the terminal before you send it again |
| "The browser did not let this page copy." | A setting of your browser | Press Ctrl+Shift+C |
| "This browser does not let the page use the microphone" | You or your browser have refused it for this address | Click the sign to the left of the address, allow the microphone, and press **Call** again |
| "Claude did not pick up" | Nobody pressed Enter in the terminal, or Claude cannot call with this login | Look in the terminal: Claude says there why |
| "Claude would not hear you" | A file on the system, such as `/etc/asound.conf`, or a sound server of your own leads the sound somewhere else | If nobody needs the file, press **Copy the line** and run it in a terminal with **Shell**: it moves the file aside. Then open a new terminal of Claude Code, and press **Call** there. If that does not help, move the file back |
| "This page was not in front any more." | The phone was locked, or another app or tab was in front | Press **Go on** |
| "The phone gives this page no sound any more" | Somebody phones, or another app has the microphone | End that, then press **Go on** |
| "There is no answer to read yet" | Claude has not finished an answer in this terminal | Wait for one. If it stays, open a new terminal |
| "Files are turned off in the settings of this system." | You or an admin have set that | Look under **Settings** at the system, or ask an admin. In a terminal your files are there all the same |
| "This file was changed on your device while it was uploaded" | Something wrote to it meanwhile | Choose it again once it does not change any more |
| "The system has … free, and this needs …" | The disk of the system is full | Delete something in a terminal, then press **Try again** |
| "This browser does not let the page use the microphone" | You, or your browser, have forbidden it | Allow it in the settings of the browser for this page |
| "There is no such port. Its address was removed, or it is not yours." | The address is old, or belongs to somebody else | Open **Ports** at your system |
| A page of yours is not under **Ports** | The program does not listen, or runs in a Docker container | Press **Look again**. For Docker see [above](#programs-with-a-web-page) |
| Git or a program does not know a new secret | The terminal is older than the secret, or the system does not get it | Look under **Secrets** at the system, and open a new terminal |
| "… was created, but without your git secrets" or "your SSH keys" | The new terminal is there, but could not get them. The message says why | Put that right, and open another terminal |
| Nobody is told of anything, although notifications are on | The browser or the computer holds them back | **Send a test**, and look at the settings of your computer. On an iPhone it has to be the installed app |
| The page speaks of an administrator who has to look at the system | Something is wrong at the platform | Tell an admin the name of the system and what the page says |

If a system does something that you do not want, or somebody else may be in it: press **Disconnect now** under **Emergency disconnect** in its settings. It shuts the system out
of the service at once, and it gets no more secrets. The machine itself goes on running until you press **Stop**. Only a [rebuild](#rebuild) lets it in again. One at AWS cannot be rebuilt, so you can only delete it.

## What others can see

**Other users** see nothing of yours. Only you can open your systems, terminals, ports and editor, and there is no way to share them. What you publish in a team, such as a note, is there for the team.

**The manager of a team** sees nothing of your systems either.

**An admin** sees on the page:

- all systems: whose they are, their size, whether they run, their versions, how many snapshots they have, and whether somebody works in
  one. Not the names of your terminals.
- the activity log: who did what and when, such as creating a system, opening a terminal or changing a secret, and from which address. Not what was typed
  or shown, and no values of secrets.

An admin can stop, update and delete your system, but cannot open it on the page. They cannot read your secrets or your notes there.

**Whoever runs the servers can do more.** Somebody with access to the machine of the service, its database and its key can read secrets and
notes. Somebody with access to Proxmox or to the AWS account can read the disks of your system: files, conversations and logins. No software prevents that. If you do not
trust them with something, do not put it there.

**What runs in your system** can read all that the system was given: each program, each extension, and Claude. A secret that is hidden on the page is not hidden from them. What
you use from a team's or an admin's secrets you can read, and so can everybody else who uses them.

**Services outside** get what you send to them:

| Who | What |
|---|---|
| The backend, or Anthropic with your Claude login | your messages, and the code that Claude reads |
| A voice service, if you choose one of its voices | the text that is read aloud |
| Anthropic, during a call | what your microphone hears |
| The maker of your browser | that there is a notification, not what it says. With some settings of the browser, also what you type, for the spell check |

The service does not store what is shown or typed in terminals. Conversations with Claude are files on your system, in your home folder.
