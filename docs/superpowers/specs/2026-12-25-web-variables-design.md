# Variables and secrets: a page for them

Status: written on 2026-12-25, after the user asked for environment variables for users.
The decisions marked (mine) are for them to check.

## Why

The service has kept secrets for people, teams and everybody since its beginning, environment variables among them, and people choose
for each system which ones it gets. But no page adds, changes or removes one: only the API does. And every value is hidden for ever,
also that of a variable which is no secret, such as `NODE_ENV=development`.

## What a person gets

- **"Variables and secrets"** in the account menu: a list of one's own, with buttons to add, change and delete. Kinds: environment variable,
  Claude API key, Bedrock credential, git token: all that the service knows today.
- **A variable can be visible (mine):** "Its value can be seen here" is a choice when it is added. The default is hidden. A visible one shows its value
  in the list and in the form. Hidden stays hidden: to make one visible, the value is entered again.
- **"On all my systems" (mine):** one of one's own can be given to every system of its owner, those made later too. Else it is chosen for
  each system, as today, and the page says which systems have it.
- **Several at once:** variables can be pasted as lines `NAME=value`, as in a `.env` file. The page shows what it understood before anything is saved, and says which lines it did not.
  Hidden by default, too.
- **Team managers** see the part of their team, **admins** also that for everybody, with "required" as the service has it. For admins it stands on the admin page.
- The settings of a system and the form for a new one link here instead of saying that secrets cannot be added on the page.
- The page says what is true today: a change reaches only terminals that are opened after it, and open ones keep the old value; whoever uses a system can read what it gets.

## How it works

- The rules for names (`secrets/variable.rs`), who may set what, limits, versions against changes that cross each other, and sealing stay as they are.
- A visible value is sealed in the database like the others. The service opens it only for whoever may use that secret already, since
  they can read it on their systems anyhow, and in no other answer, log or line of the activity.
- Changing a value without naming whether it is visible keeps what it was. Making it visible without a new value is refused.
- API tokens: what they may do with secrets today stays; they do not get visible values unless their area may read secrets, and then it is in the README.
- Migration 0018, if one is needed. 0017 belongs to the app and notifications, which are built at the same time.

## Order of precedence

Two variables of the same name: as the service does it today (the person's own, then global, then team's). The page shows which one a system gets, and which is withheld and why.

## It would be a failure if

- the value of a hidden one reaches the page, a log, the activity or an error, or stays in a field after saving, going back or signing out,
- a member of a team could see or change more than before,
- somebody believes that a variable works in a terminal that is open already,
- a pasted line that was not understood is lost without a word.

## Not now

Files as secrets, variables for a single terminal, taking them from OpenBao or another store.
