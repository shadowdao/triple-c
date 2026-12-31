"use strict";

// A program on a system asks for a page: `claude auth login`, `gh`, whatever runs `xdg-open`
// or $BROWSER. The stand-in there hands its address to each page that is attached at that
// moment, as a sequence that no terminal shows. The address is offered, and opened only by a
// press: it is hostile, whoever wrote it. It can have a code in it, so it is kept nowhere but
// in the offer, and put into the page as text only.

const PAGE_SEQUENCE = 7777;
const LONGEST_PAGE = 8192;
const MOST_OFFERS = 3;
// How often new ones are shown, and how often once there are more than fit. In between
// somebody can read and press.
const OFFERS_EVERY = 1000;
const FLOOD_EVERY = 10 * 1000;
// A program may try several ways to open one page.
const ANSWERED_FOR = 10 * 1000;

// How long what went well stays. The terminal says the rest.
const DONE_FOR = 10 * 1000;
// Of the window for a sign-in: the pages of the providers are made for this.
const SIGN_IN_SIZE = [600, 760];

// Those that are shown: `href` and `place`, and `sayEnd` if it is a sign-in. Once that was opened
// it `isUnderWay`, and `signIn` is what its address is known by, until it has come. Only one that
// a program waits for has that.
let offers = [];
let comingOffers = [];
// Whether some of those that waited were dropped for later ones.
let hadTooMany = false;
let answeredOffers = [];
let offersTimer = 0;
// A press counts for what was there half a second before.
let offersChanged = -Infinity;
let nextOffers = -Infinity;

const parsed = (text) => {
  try {
    return new URL(text);
  } catch {
    return null;
  }
};

// Whether that name is the system itself, seen from there. The browser has already made
// 127.1 and the like into 127.0.0.1.
function isOfSystem({ hostname }) {
  const name = hostname.replace(/\.$/, "");
  return /^(.+\.)?localhost$|^127(\.\d+){3}$|^0\.0\.0\.0$|^\[::1?\]$|^\[::ffff:(7f[0-9a-f]{2}:[0-9a-f]+|0:0)\]$/.test(name);
}

// The page that `data` asks for, or null if that is none that may be opened. The "end" is
// missing if something was cut off.
function readPage(data) {
  if (data.length > 6 * LONGEST_PAGE) return null;
  const found = /^(open|waits);([A-Za-z0-9+/]+={0,2});end$/.exec(data);
  if (!found) return null;
  let text;
  try {
    const bytes = Uint8Array.from(atob(found[2]), (c) => c.charCodeAt(0));
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
  const page = readAddress(text);
  // Of two ends it is not known which one the stand-in has looked at.
  const isWaited = found[1] === "waits" && page?.ends === 1;
  return page && { ...page, isWaited };
}

function readAddress(text) {
  // Before it is parsed, which drops some of them.
  if (text.length > LONGEST_PAGE || /[\s\p{Cc}\p{Cf}]/u.test(text)) return null;
  const url = parsed(text);
  if (!url || !["http:", "https:"].includes(url.protocol) || !url.hostname) return null;
  if (url.username || url.password || url.href.length > LONGEST_PAGE) return null;
  const given = url.searchParams;
  const mode = given.get("response_mode");
  const isInQuery = mode === "query" || (mode === null && !/token/.test(given.get("response_type") ?? ""));
  const ends = given.getAll("redirect_uri");
  const end = ends.map(parsed).find((one) => one !== null && isOfSystem(one));
  return {
    // As it is opened: all in ASCII, and a name in other letters as `xn--`.
    href: url.href,
    host: url.host,
    isOfSystem: isOfSystem(url),
    ends: ends.length,
    signIn: end ? { ...signInOf(end, given.getAll("state")), isInQuery } : null,
  };
}

// For each terminal that is opened here. What it still has to draw when it is left asks for
// nothing any more: it is disposed of by then, and these with it.
// "waits" says that the program which asks listens where the sign-in ends, and comes before the
// same with "open", which then changes nothing. Without it the program may only have opened a link
// of somebody else's, as Claude Code does. A stand-in from before never says it.
function listenForPages(mine) {
  mine.term.parser.registerOscHandler(PAGE_SEQUENCE, (data) => {
    hearOfPage(readPage(data));
    return true;
  });
  // A link in what is printed, which can be any text: a file, or something from the net. A sign-in
  // that ends on the system is offered, as it would end nowhere otherwise. But no program may have
  // asked for it, and whoever wrote it knows its `state` and has chosen where it ends. For other
  // links it is as in xterm.js.
  mine.term.options.linkHandler = {
    activate: (_, address) => {
      const page = readAddress(address);
      if (page?.signIn && !page.isOfSystem) {
        answeredOffers = answeredOffers.filter(({ href }) => href !== page.href);
        return hearOfPage({ ...page, isLink: true });
      }
      const isMeant = confirm(`Do you want to navigate to ${address}?\n\nWARNING: This link could potentially be dangerous`);
      if (isMeant) window.open(address, "_blank", "noopener,noreferrer");
    },
  };
}

function hearOfPage(page) {
  if (!page) return;
  const now = performance.now();
  answeredOffers = answeredOffers.filter(({ at }) => now - at < ANSWERED_FOR);
  const isSame = ({ href }) => href === page.href;
  if ([...offers, ...comingOffers, ...answeredOffers].some(isSame)) return;
  comingOffers.push(page);
  if (comingOffers.length > MOST_OFFERS) {
    comingOffers.shift();
    hadTooMany = true;
  }
  if (offersTimer) return;
  offersTimer = setTimeout(showOffers, Math.max(0, nextOffers - now));
}

function showOffers() {
  offersTimer = 0;
  // The one that somebody is at stays. Those under way do too, and do not count: somebody has
  // pressed for each of them.
  const isWanted = ({ place }) => place.matches(":hover, :focus-within");
  const others = () => offers.filter(({ isUnderWay }) => !isUnderWay);
  const [mine, coming] = [shown, comingOffers.slice(others().some(isWanted) ? 1 - MOST_OFFERS : 0)];
  comingOffers = [];
  const most = MOST_OFFERS - coming.length;
  const isFlood = hadTooMany || others().length > most;
  hadTooMany = false;
  while (others().length > most) dropOffer(others().find((offer) => !isWanted(offer)) ?? others()[0]);
  for (const page of coming) addOffer(mine, page);
  offersChanged = performance.now();
  nextOffers = offersChanged + (isFlood ? FLOOD_EVERY : OFFERS_EVERY);
  element("pages").hidden = false;
  const { host, isLink } = coming.at(-1);
  const what = isLink ? `A link on ${mine.system.name} leads to` : `A program on ${mine.system.name} wants to open`;
  setText(element("pages-said"), `${what} a page of ${host}. Control, Shift and the up arrow, then Tab, lead to it.`);
}

function dropOffer(offer) {
  const hadFocus = offer.place.contains(document.activeElement);
  offer.place.remove();
  offers = offers.filter((other) => other !== offer);
  offersChanged = performance.now();
  if (offers.length === 0) {
    element("pages").hidden = true;
    setText(element("pages-said"), "");
  }
  if (hadFocus) shown?.term.focus();
}

// Said below what is asked, in place of what was there.
function tellIn(about, ...texts) {
  about.replaceChildren();
  for (const text of texts) added(about, "p", text);
}

function addOffer(mine, { href, host, isOfSystem, signIn, isLink = false, isWaited = false }) {
  const { name, has_web_ports, id } = mine.system;
  const place = added(element("pages"), "div", "", "offer");
  place.role = "group";
  const offer = { href, place, system: mine.system, signIn: null, isUnderWay: false };
  offers.push(offer);
  const what = isOfSystem ? "wants to open an address of the system itself:" : "wants to open a page of";
  const where = `in “${element("title").textContent}” on ${name}`;
  const asks = added(place, "p", isLink ? `A link ${where} leads to a page of ` : `A program ${where} ${what} `);
  // The whole of it: what counts is at its end.
  added(asks, "strong", host, "host");
  place.ariaLabelledByElements = [asks];
  const about = added(place, "div", "", "about-page");
  const whole = added(place, "details", "", "more");
  added(whole, "summary", "Whole address");
  added(whole, "code", href, "value");
  const actions = added(place, "div", "", "actions");
  const noteAnswer = () => {
    answeredOffers = [...answeredOffers, { href, at: performance.now() }].slice(-MOST_OFFERS);
  };
  const leaveIt = () => {
    noteAnswer();
    dropOffer(offer);
    shown?.term.focus();
  };
  offer.about = about;

  if (isOfSystem) {
    added(about, "p", "Your browser cannot reach it there, and would look on your own computer.");
    if (has_web_ports) {
      const ports = added(about, "p", "To see it, give its port an address: ");
      const link = added(ports, "a", `open “Ports” at ${name}`);
      link.href = `/terminal#system=${encodeURIComponent(id)}`;
      link.target = "_blank";
      ports.append(".");
    }
  } else {
    if (signIn) {
      offer.sayEnd = () =>
        tellIn(
          about,
          ...(isLink
            ? ["No program has asked for it. Go on only if you have just started this sign-in yourself."]
            : isWaited
              ? []
              : ["It is not known whether a program waits for this sign-in. Go on only if you have just started it yourself."]),
          theExtension.canTake(signIn)
            ? isWaited
              ? "This sign-in ends at an address that only the system can reach. Your browser extension brings it there."
              : "This sign-in ends at an address that only the system can reach. Then finish it on the page that comes."
            : "This sign-in ends at an address that only the system can reach. If you have the browser extension, press “Wait for a sign-in” in it before you open the page.",
        );
      offer.sayEnd();
    }
    const open = addedButton(actions, "Open", "primary", async () => {
      if (open.ariaDisabled === "true" || isTooSoon(open, offersChanged)) return;
      if (!signIn) {
        window.open(href, "_blank", "noopener,noreferrer");
        return leaveIt();
      }
      const canTake = theExtension.canTake(signIn);
      let answer = "no";
      if (theExtension.canHear(signIn)) {
        // First, as a provider that knows somebody already is quick. A browser lets a page
        // open a window for some seconds after a press.
        open.ariaDisabled = "true";
        answer = await theExtension.expect(signIn);
        if (!offers.includes(offer)) return;
      }
      const isBrought = answer === "yes";
      window.open(href, "_blank", isBrought ? signInWindow() : "noopener,noreferrer");
      noteAnswer();
      offersChanged = performance.now();
      offer.sayEnd = null;
      offer.isUnderWay = true;
      if (isWaited) offer.signIn = signIn;
      const rest = "If it ends at a page that your browser cannot open, copy the whole address of that page and finish it here.";
      // Also if that is known only later.
      offer.sayBlocked = (port) => {
        if (port !== (new URL(signIn.end).port || "80")) return;
        tellIn(about, "Another service has opened a sign-in that ends at the same port. So your browser extension brings neither.", rest);
        offer.finish.className = "primary";
      };
      if (answer === "blocked") {
        tellIn(about, "It was opened in a new tab. Another service has opened a sign-in that ends at the same port. So your browser extension brings neither.", rest);
      } else if (!isBrought) {
        const canWait = canTake && theExtension.version !== null;
        const hint = "Your browser extension cannot wait for this one by itself: press “Wait for a sign-in” in it before you sign in.";
        tellIn(about, `It was opened in a new tab. ${canWait ? hint : rest}`, ...(canWait ? [rest] : []));
      } else {
        const next = isWaited ? `The rest goes to the program on ${name} by itself.` : "Then finish it on the page that comes.";
        tellIn(about, `Sign in in the window that has opened. ${next}`, rest);
        // The browser does not say whether it has let the window come up.
        const again = added(about, "p", "Is there no window? Then ");
        const link = added(again, "a", "open it in a tab");
        link.href = href;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        again.append(".");
      }
      const finish = document.createElement("button");
      finish.type = "button";
      finish.className = isBrought ? "" : "primary";
      finish.textContent = "Finish a sign-in";
      finish.addEventListener("click", () => {
        if (isTooSoon(finish, offersChanged)) return;
        leaveIt();
        askForAddress(mine.system);
      });
      offer.finish = finish;
      open.replaceWith(finish);
      finish.focus();
    });
  }
  const dismiss = addedButton(actions, "Dismiss", "", () => {
    if (!isTooSoon(dismiss, offersChanged)) leaveIt();
  });
}

// In front of this one, in its middle.
function signInWindow() {
  const [width, height] = SIGN_IN_SIZE;
  const [left, top] = [screenX + (outerWidth - width) / 2, screenY + (outerHeight - height) / 2].map((at) => Math.max(0, Math.round(at)));
  return `popup,noopener,noreferrer,width=${width},height=${height},left=${left},top=${top}`;
}

// It may be set up while this is open.
window.addEventListener("extension", () => {
  for (const { sayEnd } of offers) sayEnd?.();
});

window.addEventListener("sign-in-blocked", ({ detail }) => {
  for (const { sayBlocked } of offers) sayBlocked?.(detail);
});

// A sign-in that was opened here has come to /finish, which gives its address to this page. It
// needs no other press: the program that has asked for the page listens at that port itself, so
// nobody else has chosen where the sign-in ends. One that lies could call the port itself. What
// is not known here stays there, and is asked about.
const signIns = new BroadcastChannel(SIGN_INS);
const isMine = (brought) => !isSignedOut() && offers.find(({ signIn }) => signIn && isSameSignIn(signIn, brought));
signIns.onmessage = ({ data }) => {
  const { kind, key } = data;
  if (kind === "whose") {
    const offer = isMine(data.signIn);
    if (!offer) return;
    // There can be more pages like this one.
    offer.key ??= Math.random();
    signIns.postMessage({ kind: "mine", key, by: offer.key, name: offer.system.name });
  }
  if (kind !== "take") return;
  const url = parsed(data.address);
  const offer = url && isMine(signInOf(url, url.searchParams.getAll("state")));
  if (!offer || offer.key !== data.by) return;
  signIns.postMessage({ kind: "taken", key });
  handOver(offer, data.address);
};

async function handOver(offer, address) {
  const { about, place } = offer;
  const { id, name } = offer.system;
  // Once.
  offer.signIn = null;
  offer.isUnderWay = false;
  // The terminal goes on.
  if (place.contains(document.activeElement)) shown?.term.focus();
  offer.finish.remove();
  tellIn(about, `Handing the address to the program on ${name}.`);
  let isDone = false;
  try {
    const answer = await change("POST", `/api/systems/${encodeURIComponent(id)}/sign-in`, { address });
    if (!answer) {
      tellIn(about, `The address was not given to the program on ${name}: ${whyNobody()}.`, "Sign in here, then start the sign-in of your program again.");
    } else if (answer.status >= 400) {
      showAnswer(about, answer, name);
    } else {
      isDone = true;
      tellIn(about, `Handed to the program on ${name}. Look in its terminal whether you are signed in.`);
    }
  } catch (error) {
    showFailure(about, error, name);
  }
  if (!offers.includes(offer)) return;
  setText(element("pages-said"), about.innerText);
  if (isDone) setTimeout(() => goByItself(offer), DONE_FOR);
}

// Not while somebody is in it with the keyboard. The mouse may only lie where it pressed "Open".
function goByItself(offer) {
  if (!offers.includes(offer)) return;
  if (offer.place.matches(":focus-within")) setTimeout(() => goByItself(offer), OFFERS_EVERY);
  else dropOffer(offer);
}

// They belong to the terminal that is left.
function dropPages() {
  clearTimeout(offersTimer);
  offersTimer = 0;
  comingOffers = [];
  answeredOffers = [];
  hadTooMany = false;
  nextOffers = -Infinity;
  for (const { place } of offers) place.remove();
  offers = [];
  element("pages").hidden = true;
  setText(element("pages-said"), "");
}
