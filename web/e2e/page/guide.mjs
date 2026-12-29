// Takes the pictures of ../../docs/user-guide.md: see ../../server/tests/guide.rs.

import { button, check, dialog, sees, start, until } from "./browser.mjs";

const { PICTURES, ADMIN_SESSION } = process.env;
check(PICTURES, "PICTURES does not say where the pictures go");

const CHAT = [
  "\x1b[2J\x1b[H\x1b[1m> The total in the shopping cart is wrong with two coupons. Find out why.\x1b[0m",
  "",
  "* I looked at how the total is calculated in \x1b[36msrc/cart.ts\x1b[0m.",
  "",
  "  The second coupon is taken off the full price, and not off what is left",
  "  after the first one. With two coupons of 10 % a cart of 100.00 costs",
  "  80.00, and it should cost 81.00.",
  "",
  "* Update(src/cart.ts)",
  "\x1b[31m  - const total = price - price * first - price * second;\x1b[0m",
  "\x1b[32m  + const total = price * (1 - first) * (1 - second);\x1b[0m",
  "",
  "* All 42 tests pass. Shall I also add one with two coupons?",
  "",
  "",
].join("\r\n");

const world = await start({ opensTabs: true, allowsMicrophone: true });
const { way, context, api, create, problems } = world;
const mine = way.session;

const heading = (page, name) => page.getByRole("heading", { name, exact: true });
const partOf = (page, name) => page.locator(".part", { has: heading(page, name) });
const isAt = (page, title) => until(`the title is "${title}"`, async () => (await page.locator("#title").textContent()) === title);
const openAt = async (path, title) => {
  const page = await context.newPage();
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
  await page.goto(`${way.origin}${path}`);
  if (title) await isAt(page, title);
  return page;
};
// What is between the upper end of `from` and the lower end of `to`, over the whole width; or
// the first `height` of the page.
const take = async (page, name, { from = null, to = from, height = 800 } = {}) => {
  // The page scrolls inside itself, so all of it has to fit.
  if (to) await page.setViewportSize({ width: 1280, height: 4000 });
  await page.evaluate(() => (document.activeElement?.blur(), document.fonts.ready));
  await page.mouse.move(0, 0);
  const first = from && (await from.boundingBox());
  const last = to && (await to.boundingBox());
  const y = first ? Math.max(0, first.y - 10) : 0;
  const end = last ? last.y + last.height + 10 : height;
  await page.screenshot({ path: `${PICTURES}/${name}.png`, clip: { x: 0, y, width: 1280, height: end - y } });
};

try {
  for (const { id } of await api("GET", "/api/secrets")) await api("DELETE", `/api/secrets/${id}`);
  const value = { env: { variable: "SHOP_TEST_DATABASE", value: "made-up" } };
  await api("POST", "/api/secrets", { scope: "user", name: "Database for tests", value, on_all_systems: true });
  const id = await create("shop");

  // The list, with its overview.
  let page = await openAt("/terminal", "Systems");
  await sees(page, "handbook");
  await page.locator("summary", { hasText: "Ports" }).click();
  await sees(page, "3000");
  await take(page, "systems", { to: page.locator(".port, .ports, details[open]").last() });

  await button(page, /^Continue a conversation/).click();
  await dialog(page).getByText("Why is the search slow?").waitFor();
  await take(page, "continue", { from: dialog(page) });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.keyboard.press("Escape");
  await button(page, /^New terminal/).click();
  await button(page, "Create terminal").waitFor();
  await take(page, "new-terminal", { from: heading(page, "shop"), to: button(page, "Create terminal") });
  await page.close();

  page = await openAt("/terminal#new", "New system");
  await page.getByLabel("Name", { exact: true }).fill("handbook");
  await button(page, "Create system").waitFor();
  await take(page, "new-system", { to: button(page, "Create system") });
  await page.close();

  // A terminal with the box, and a page that a program wants to open.
  const { id: terminal } = await api("POST", `/api/systems/${id}/terminals`, { kind: "claude", name: "cart" });
  page = await openAt(`/terminal#terminal=${id}/${terminal}`);
  await until("the connection is there", () => page.evaluate(() => isOpen(shown?.socket)));
  const prints = (text) => page.evaluate((text) => sendTyped(shown, encoder.encode(text)), text);
  await prints(CHAT);
  await sees(page, "Attached.");
  await button(page, "Write").click();
  await page.getByLabel("Message to Claude").fill("Yes, please. Also one with a coupon of 100 %.\nThen commit it.");
  await page.setViewportSize({ width: 1280, height: 660 });
  await take(page, "terminal", { height: 660 });
  await button(page, "Close").click();
  const address = Buffer.from("https://sign-in.example.com/authorize?for=shop").toString("base64");
  await prints(`\x1b]7777;open;${address};end\x07`);
  await sees(page, "wants to open a page of");
  await take(page, "offer", { height: 420 });
  await page.close();

  page = await openAt("/terminal#settings", "Settings");
  await page.getByRole("combobox", { name: "Permission mode" }).selectOption({ label: "Accept edits" });
  await page.getByLabel("Instructions", { exact: true }).fill("Answer in short sentences.\nRun the tests before you say that something is done.");
  await until("both are saved", async () => (await page.getByText("Saved.", { exact: false }).count()) >= 2);
  await take(page, "settings", { from: partOf(page, "What Claude may do"), to: partOf(page, "Instructions") });
  await page.close();

  page = await openAt("/terminal#variables", "Variables and secrets");
  await sees(page, "Database for tests");
  await take(page, "variables");
  await page.close();

  await api("POST", `/api/systems/${id}/snapshots`, { label: "before the move" });
  await until("the snapshot is there", async () => {
    const system = await api("GET", `/api/systems/${id}`);
    return system.step === null;
  });
  page = await openAt(`/terminal#system=${id}`);
  await button(page, "Go back to “before the move”").waitFor();
  await take(page, "snapshots", { from: partOf(page, "Snapshots") });
  await page.close();

  // For admins.
  way.session = ADMIN_SESSION;
  await api("POST", "/api/teams", { name: "Shop", oidc_group: "developers", manager_group: "leads" });
  page = await openAt("/admin#teams", "Teams");
  await sees(page, "Its members");
  await take(page, "teams", { height: 520 });
  await page.close();
  page = await openAt("/admin#limits", "Limits");
  await sees(page, "No group has limits.");
  await take(page, "limits", { height: 700 });
  await page.close();
  page = await openAt("/admin#updates", "Updates");
  await heading(page, "Emergencies").waitFor();
  await page.locator("summary", { hasText: "Declare an emergency" }).click();
  await page.getByLabel("What people read").fill("A hole in the kernel, which is used already.");
  await take(page, "emergency", { from: partOf(page, "Emergencies"), to: button(page, "Declare it") });
  way.session = mine;
  check(problems.length === 0, problems.join("\n"));
} catch (error) {
  console.error(error.stack);
  process.exitCode = 1;
} finally {
  await world.stop();
}
