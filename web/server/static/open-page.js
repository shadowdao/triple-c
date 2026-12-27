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

// Those that are shown: `href` and `place`.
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
  const found = /^open;([A-Za-z0-9+/]+={0,2});end$/.exec(data);
  if (!found) return null;
  let text;
  try {
    const bytes = Uint8Array.from(atob(found[1]), (c) => c.charCodeAt(0));
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
  // Before it is parsed, which drops some of them.
  if (text.length > LONGEST_PAGE || /[\s\p{Cc}\p{Cf}]/u.test(text)) return null;
  const url = parsed(text);
  if (!url || !["http:", "https:"].includes(url.protocol) || !url.hostname) return null;
  if (url.username || url.password || url.href.length > LONGEST_PAGE) return null;
  const ends = url.searchParams.getAll("redirect_uri").map(parsed);
  return {
    // As it is opened: all in ASCII, and a name in other letters as `xn--`.
    href: url.href,
    host: url.host,
    isOfSystem: isOfSystem(url),
    isSignIn: ends.some((end) => end !== null && isOfSystem(end)),
  };
}

// For each terminal that is opened here. What it still has to draw when it is left asks for
// nothing any more: it is disposed of by then, and these with it.
function listenForPages(mine) {
  mine.term.parser.registerOscHandler(PAGE_SEQUENCE, (data) => {
    hearOfPage(readPage(data));
    return true;
  });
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
  // The one that somebody is at stays.
  const isWanted = ({ place }) => place.matches(":hover, :focus-within");
  const [mine, coming] = [shown, comingOffers.slice(offers.some(isWanted) ? 1 - MOST_OFFERS : 0)];
  comingOffers = [];
  const most = MOST_OFFERS - coming.length;
  const isFlood = hadTooMany || offers.length > most;
  hadTooMany = false;
  while (offers.length > most) dropOffer(offers.find((offer) => !isWanted(offer)) ?? offers[0]);
  for (const page of coming) offers.push({ href: page.href, place: addOffer(mine, page) });
  offersChanged = performance.now();
  nextOffers = offersChanged + (isFlood ? FLOOD_EVERY : OFFERS_EVERY);
  element("pages").hidden = false;
  const { host } = coming.at(-1);
  setText(element("pages-said"), `A program on ${mine.system.name} wants to open a page of ${host}. Control, Shift and the up arrow, then Tab, lead to it.`);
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

function addOffer(mine, { href, host, isOfSystem, isSignIn }) {
  const { name, has_web_ports, id } = mine.system;
  const place = added(element("pages"), "div", "", "offer");
  place.role = "group";
  const what = isOfSystem ? "wants to open an address of the system itself:" : "wants to open a page of";
  const asks = added(place, "p", `A program in “${element("title").textContent}” on ${name} ${what} `);
  // The whole of it: what counts is at its end.
  added(asks, "strong", host, "host");
  place.ariaLabelledByElements = [asks];
  const about = added(place, "div", "", "about-page");
  const whole = added(place, "details", "", "more");
  added(whole, "summary", "Whole address");
  added(whole, "code", href, "value");
  const actions = added(place, "div", "", "actions");
  const answer = () => {
    answeredOffers = [...answeredOffers, { href, at: performance.now() }].slice(-MOST_OFFERS);
  };
  const leaveIt = () => {
    answer();
    dropOffer(offers.find((offer) => offer.place === place));
    shown?.term.focus();
  };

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
    if (isSignIn) {
      added(
        about,
        "p",
        "This sign-in ends at an address that only the system can reach. If you have the browser extension, press “Wait for a sign-in” in it before you open the page.",
      );
    }
    const open = addedButton(actions, "Open", "primary", () => {
      if (isTooSoon(open, offersChanged)) return;
      window.open(href, "_blank", "noopener,noreferrer");
      if (!isSignIn) return leaveIt();
      answer();
      offersChanged = performance.now();
      about.replaceChildren();
      added(
        about,
        "p",
        "It was opened in a new tab. If the sign-in ends at a page that your browser cannot open, copy the whole address of that page and finish it here.",
      );
      const finish = document.createElement("button");
      finish.type = "button";
      finish.className = "primary";
      finish.textContent = "Finish a sign-in";
      finish.addEventListener("click", () => {
        if (isTooSoon(finish, offersChanged)) return;
        leaveIt();
        askForAddress(mine.system);
      });
      open.replaceWith(finish);
      finish.focus();
    });
  }
  const dismiss = addedButton(actions, "Dismiss", "", () => {
    if (!isTooSoon(dismiss, offersChanged)) leaveIt();
  });
  return place;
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
