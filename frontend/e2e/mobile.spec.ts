import { type APIRequestContext, expect, type Locator, type Page, test } from "@playwright/test";
import { call, detail, expectView, holdBack, letOn, record, row, sayImage, visit, whollyOnScreen } from "./support";

function tabbar(page: Page) {
  return page.locator("#m-tabbar");
}

test("the bottom tab bar holds home, calendar, tasks, memos and ほか", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  await expect(page.locator(".topbar")).toBeHidden();
  await expect(tabbar(page).getByRole("link")).toHaveText(["ホーム", "カレンダー", "タスク", "メモ", "ほか"]);

  await tabbar(page).getByRole("link", { name: "タスク" }).click();
  await expect(page).toHaveURL(/\/tasks$/);
  await expect(page.getByRole("radiogroup", { name: "タスクの種類" })).toBeVisible();
  await expect(tabbar(page).getByRole("link", { name: "タスク" })).toHaveClass(/\bon\b/);
});

test("the calendar opens on a single day in the narrow layout", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  await tabbar(page).getByRole("link", { name: "カレンダー" }).click();
  await expect(page).toHaveURL(/\/calendar\?unit=day/);
  await expect(page.getByRole("navigation", { name: "表示の単位" }).getByRole("link", { name: "日" })).toHaveAttribute(
    "aria-current",
    "true",
  );
});

test("an event's own link keeps it open when the narrow layout turns to a single day", async ({ page, request }) => {
  const e = await record(request, "events", "リンクで開く予定", { fields: { Start: "2026-12-09 13:00", End: "2026-12-09 14:00" } });
  await visit(page, `/calendar?record=${e.id}`, /^カレンダー/);
  await expect(page).toHaveURL(/unit=day/);
  await expect(page).toHaveURL(new RegExp(`record=${e.id}`));
  await expect(detail(page).getByLabel("題名")).toHaveValue("リンクで開く予定");
});

test("ほか lists the other tabs and leads into the settings and memory menus", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  await tabbar(page).getByRole("link", { name: "ほか" }).click();
  await expect(page).toHaveURL(/\/more$/);
  await expectView(page, "ほか");
  for (const name of ["相手", "物", "契約", "記憶", "設定"]) {
    await expect(page.locator("#pane").getByRole("link", { name: new RegExp(`^${name}`) })).toBeVisible();
  }
  await expect(tabbar(page).getByRole("link", { name: "ほか" })).toHaveClass(/\bon\b/);

  await page.locator("#pane").getByRole("link", { name: /^設定/ }).click();
  await expect(page).toHaveURL(/\/settings\/menu$/);
  await expect(page.getByRole("link", { name: "登録したモデル" })).toBeVisible();
  await page.getByRole("link", { name: "登録したモデル" }).click();
  await expect(page).toHaveURL(/\/settings\/models$/);
  await expect(page.locator(".m-title")).toHaveText("登録したモデル");

  await page.goto("/more");
  await page.locator("#pane").getByRole("link", { name: /^記憶/ }).click();
  await expect(page).toHaveURL(/\/memory\/menu$/);
  await page.getByRole("link", { name: /^心得/ }).click();
  await expect(page).toHaveURL(/\/memory\/core$/);
});

test("the chat peeks above the tab bar, opens over the whole screen, and closes", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  const peek = page.getByRole("button", { name: "会話を引き上げる" });
  const close = page.getByRole("button", { name: "閉じる" });
  await expect(peek).toBeVisible();
  await expect(close).toBeHidden();

  await peek.click();
  await expect(close).toBeVisible();
  await expect(peek).toBeHidden();
  const box = await page.locator(".chat").boundingBox();
  expect(box?.y).toBe(0);

  await close.click();
  await expect(peek).toBeVisible();
  await expect(close).toBeHidden();
});

/** Pull with a finger from the middle of an element. */
async function pull(page: Page, selector: string, by: number) {
  const box = await page.locator(selector).boundingBox();
  if (!box) throw new Error(`no ${selector}`);
  const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
  const cdp = await page.context().newCDPSession(page);
  const touch = (type: "touchStart" | "touchMove" | "touchEnd", at?: number) =>
    cdp.send("Input.dispatchTouchEvent", { type, touchPoints: at === undefined ? [] : [{ x, y: at }] });
  await touch("touchStart", y);
  for (let i = 1; i <= 10; i++) await touch("touchMove", y + (by * i) / 10);
  await touch("touchEnd");
}

test("the chat is pulled up by its peek and down by its bar", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  await pull(page, ".m-peek", -400);
  await expect(page.locator(".m-sheetbar")).toBeInViewport();
  await expect.poll(async () => (await page.locator(".chat").boundingBox())?.y).toBe(0);

  await pull(page, ".m-sheetbar", 400);
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
  await expect(page.locator("#messages")).toBeHidden();
});

test("starting to write opens the chat, on the newest message", async ({ page, request }) => {
  for (let i = 0; i < 12; i++) await call(request, "ConsoleService", "PostMessage", { text: `スマホの発言 ${i}\n\n${"長い話。".repeat(30)}` });
  await visit(page, "/", /^ホーム/);
  await expect(page.locator(".m-peek")).toContainText("スマホの発言 11");
  await page.getByPlaceholder(/に頼む$/).focus();
  await expect(page.locator(".m-sheetbar")).toBeVisible();
  const atEnd = () => page.locator("#messages").evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight);
  await expect.poll(atEnd).toBeLessThan(2);

  await call(request, "ConsoleService", "PostMessage", { text: `あとから来た発言\n\n${"続き。".repeat(40)}` });
  await expect(page.getByTestId("message").filter({ hasText: "あとから来た発言" })).toBeVisible();
  await expect.poll(atEnd).toBeLessThan(2);
});

for (const where of ["all", "list"] as const) {
  test(`a message is sent with one tap while typing, the keyboard goes with it, and a tap on the box writes again, in ${where}`, async ({ page }) => {
    await page.addInitScript((to) => localStorage.setItem("famulen.talk", to), where);
    await visit(page, "/", /^ホーム/);
    await page.getByRole("button", { name: "会話を引き上げる" }).click();
    const say = page.getByPlaceholder(/に頼む$/);
    const text = `明日の天気を見て ${where}`;
    await say.fill(text);
    await expect(page.locator("#m-tabbar")).toBeHidden();

    await page.getByRole("button", { name: "送る", exact: true }).tap();
    // The stream beside an open talk keeps what is sent too, hidden.
    await expect(page.getByRole("log").getByTestId("message").filter({ hasText: text })).toBeVisible();
    await expect(say).toHaveValue("");
    await expect(say).not.toBeFocused();
    await expect(page.locator("#m-tabbar")).toBeVisible();

    await say.tap();
    await expect(say).toBeFocused();
    await page.keyboard.type("続けて書く");
    await expect(say).toHaveValue("続けて書く");
  });
}

test("on a touch screen with a keyboard attached, what is sent by its keys leaves the box written in", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  const say = page.getByPlaceholder(/に頼む$/);
  await say.fill("キーで送る");
  await page.keyboard.press("Control+Enter");
  await expect(page.getByTestId("message").filter({ hasText: "キーで送る" })).toBeVisible();
  await expect(say).toHaveValue("");
  await expect(say).toBeFocused();
});

test("a box tapped again while a tapped message is on its way is emptied with the keyboard put away", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  const say = page.getByPlaceholder(/に頼む$/);
  const sent = await holdBack(page, "Send");
  await say.fill("届くのが遅い");
  await page.getByRole("button", { name: "送る", exact: true }).tap();
  await sent.arrived(1);
  await expect(say).not.toBeFocused();

  await say.tap();
  await expect(say).toBeFocused();
  sent.letGo();
  await expect(page.getByTestId("message").filter({ hasText: "届くのが遅い" })).toBeVisible();
  await expect(say).toHaveValue("");
  await expect(say).not.toBeFocused();
  await say.tap();
  await page.keyboard.type("続けて書く");
  await expect(say).toHaveValue("続けて書く");
});

test("while typing on a touch screen, a button beside the box puts the keyboard away and leaves what is written", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  const say = page.getByPlaceholder(/に頼む$/);
  const away = page.getByRole("button", { name: "キーボードをしまう" });
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  await expect(away).toBeHidden();

  await say.tap();
  await say.fill("書きかけ");
  // On iOS a tapped button does not take the focus.
  await away.evaluate((el: HTMLElement) => el.click());
  await expect(say).not.toBeFocused();
  await expect(away).toBeHidden();
  await expect(say).toHaveValue("書きかけ");
  await expect(page.locator("#m-tabbar")).toBeVisible();
  await expect(page.locator(".m-sheetbar")).toBeVisible();

  await say.tap();
  await expect(away).toBeVisible();
  await away.tap();
  await expect(say).not.toBeFocused();

  // A tap on what is said puts the keyboard away too.
  await say.tap();
  await page.locator("#messages").tap();
  await expect(say).not.toBeFocused();
  await expect(page.locator("#m-tabbar")).toBeVisible();
});

test("closing the chat while typing puts the keyboard away with it", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  const say = page.getByPlaceholder(/に頼む$/);
  const peek = page.getByRole("button", { name: "会話を引き上げる" });
  await peek.click();
  await say.fill("書きかけ");
  await expect(page.locator("#composer").getByRole("button")).toHaveText(["続き", "新しい話", "", "", "送る"]);
  // On iOS a tapped button does not take the focus.
  await page.getByRole("button", { name: "閉じる" }).evaluate((el: HTMLElement) => el.click());
  await expect(say).not.toBeFocused();
  await expect(peek).toBeVisible();
  await expect(page.locator("#m-tabbar")).toBeVisible();
  await expect(say).toHaveValue("書きかけ");

  await say.focus();
  await pull(page, ".m-sheetbar", 300);
  await expect(peek).toBeVisible();
  await expect(say).not.toBeFocused();
});

/** Lay an on-screen keyboard over all but this part of the screen, the way iOS does. */
async function keyboard(page: Page, seen: { top: number; height: number }) {
  await page.evaluate(({ top, height }) => {
    if (!window.visualViewport) throw new Error("no visual viewport");
    Object.defineProperty(window.visualViewport, "height", { value: height, configurable: true });
    Object.defineProperty(window.visualViewport, "offsetTop", { value: top, configurable: true });
    window.visualViewport.dispatchEvent(new Event("resize"));
  }, seen);
}

for (const size of [
  { name: "upright", viewport: { width: 390, height: 844 }, seen: { top: 0, height: 380 } },
  { name: "upright, panned by the browser", viewport: { width: 390, height: 844 }, seen: { top: 180, height: 380 } },
  { name: "under a tall keyboard", viewport: { width: 390, height: 664 }, seen: { top: 0, height: 250 } },
]) {
  test(`many lines being written stay over the keyboard, ${size.name}`, async ({ page, request }) => {
    await page.setViewportSize(size.viewport);
    await visit(page, "/", /^ホーム/);
    await call(request, "ConsoleService", "Send", { text: "e2e-long-bash", workgroup: "all" });
    await expect(page.locator(".m-peek")).toContainText("確認 1");
    const say = page.getByPlaceholder(/に頼む$/);
    await say.focus();
    await keyboard(page, size.seen);
    const lines = Array.from({ length: 5 }, (_, i) => `${i + 1} 行目`);
    await say.fill(lines.join("\n"));
    const bottom = size.seen.top + size.seen.height;
    const within = async (selector: string) => {
      const box = await page.locator(selector).boundingBox();
      return !!box && box.y >= size.seen.top && box.y + box.height <= bottom;
    };
    await expect.poll(() => within("#say")).toBe(true);
    expect(await within("#composer")).toBe(true);
    expect(await within("#composer .send")).toBe(true);
    if (size.seen.height >= 380) expect(await say.evaluate((el) => el.scrollHeight - el.clientHeight)).toBeLessThanOrEqual(0);

    await say.fill([...lines, ...lines, ...lines].join("\n"));
    expect(await within("#composer")).toBe(true);
    expect(await say.evaluate((el) => el.scrollHeight > el.clientHeight && el.clientHeight >= 40)).toBe(true);

    await say.fill("");
    await page.locator("#messages").evaluate(() => (document.activeElement as HTMLElement).blur());
    await keyboard(page, { top: 0, height: size.viewport.height });
    const card = page.getByTestId("approval");
    await card.getByRole("button", { name: "却下" }).click();
    await expect(card).toHaveCount(0);
  });
}

test("changing page closes the chat sheet", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  await expect(page.locator("#messages")).toBeVisible();
  await page.goto("/tasks");
  await expectView(page, "タスク");
  await page.locator("#m-tabbar").getByRole("link", { name: "メモ" }).click();
  await expect(page.locator("#messages")).toBeHidden();
});

test("the workgroup chip opens a sheet, and choosing there narrows the console", async ({ page }) => {
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: /^ワークグループを選ぶ/ }).click();
  const sheet = page.getByRole("dialog", { name: "ワークグループ" });
  await expect(sheet).toBeVisible();

  await sheet.getByRole("button", { name: "仕事" }).click();
  await expect(sheet).toBeHidden();
  await expect(page.getByRole("button", { name: "ワークグループを選ぶ（いまは仕事）" })).toBeVisible();
  await page.reload();
  await expect(page.getByRole("button", { name: "ワークグループを選ぶ（いまは仕事）" })).toBeVisible();

  await page.getByRole("button", { name: /^ワークグループを選ぶ/ }).click();
  await expect(sheet.getByRole("button", { name: "仕事" })).toHaveAttribute("aria-pressed", "true");
  await sheet.getByRole("button", { name: "すべて" }).click();
  await expect(page.getByRole("button", { name: "ワークグループを選ぶ（いまはすべて）" })).toBeVisible();
});

test("the memo list opens one memo on its own, and the back link returns to the list", async ({ page, request }) => {
  const memo = await record(request, "memos", "スマホで読むメモ", { notes: "本文です" });
  await visit(page, "/memos", "メモ");
  await row(page, "スマホで読むメモ").getByRole("link").click();
  await expect(page).toHaveURL(new RegExp(`/memos\\?id=${memo.id}$`));
  await expect(detail(page).getByLabel("題名")).toHaveValue("スマホで読むメモ");
  await expect(row(page, "スマホで読むメモ")).toBeHidden();

  await page.getByRole("link", { name: "メモへ戻る" }).click();
  await expect(page).toHaveURL(/\/memos$/);
  await expect(row(page, "スマホで読むメモ")).toBeVisible();

  // What was opened stays beside the composer, and the button that adds stands above it.
  const add = page.getByRole("button", { name: "メモを書く" });
  const [button, chat] = [await add.boundingBox(), await page.locator(".chat").boundingBox()];
  expect((button?.y ?? 0) + (button?.height ?? 0)).toBeLessThanOrEqual(chat?.y ?? 0);
  await add.tap();
  await expect(page.getByRole("dialog")).toBeVisible();
});

test("the task page's floating button opens the dialog that adds a task", async ({ page }) => {
  await visit(page, "/tasks", "タスク");
  await page.getByRole("button", { name: "タスクを足す" }).click();
  await page.getByRole("dialog").getByLabel("何をするか").fill("スマホで足す");
  await page.getByRole("dialog").getByRole("button", { name: "足す", exact: true }).click();
  await expect(detail(page).getByLabel("題名")).toHaveValue("スマホで足す");
});

test("a task is called off on its page and taken up again on a phone", async ({ page, request }) => {
  const t = await record(request, "tasks", "スマホで取り消す手配");
  await visit(page, `/tasks?id=${t.id}`, /^タスク/);
  const off = detail(page).getByRole("button", { name: "やめる", exact: true });
  await expect(off).toBeVisible();
  expect(await whollyOnScreen(page, off)).toBe(true);
  await off.click();
  await expect(detail(page).getByRole("button", { name: "まだに戻す" })).toBeVisible();
  await detail(page).getByRole("button", { name: "まだに戻す" }).click();
  await expect(off).toBeVisible();
});

test("the vault opens from the settings menu and takes a secret on the page, not through the chat", async ({ page }) => {
  await visit(page, "/settings/menu", "設定");
  await page.getByRole("link", { name: "金庫" }).click();
  await expect(page).toHaveURL(/\/settings\/vault$/);
  await expect(page.locator(".m-title")).toHaveText("金庫");
  const value = page.getByLabel("中身", { exact: true });
  await value.scrollIntoViewIfNeeded();
  await expect(value).toBeInViewport();
  await expect(value).toHaveAttribute("type", "password");
  await expect(page.getByRole("button", { name: "入れる" })).toBeInViewport();
});

test("the console is an app over all its pages once put on the home screen", async ({ page, request }) => {
  for (const path of ["/", "/tasks", "/settings/services"]) {
    await page.goto(path);
    await expect(page.locator('link[rel="manifest"]')).toHaveAttribute("href", "/icons/male/manifest.webmanifest");
  }
  for (const portrait of ["male", "female"]) {
    const answer = await request.get(`/icons/${portrait}/manifest.webmanifest`);
    expect(answer.ok()).toBe(true);
    expect(answer.headers()["content-type"]).toContain("application/manifest+json");
    const manifest = (await answer.json()) as { icons: { src: string; type: string; purpose?: string }[] };
    // The same app whichever portrait it was put on the home screen with.
    expect(manifest).toMatchObject({ id: "/", scope: "/", start_url: "/", display: "standalone" });
    expect(manifest.icons.some((i) => i.purpose === "maskable")).toBe(true);
    for (const icon of manifest.icons) {
      expect(icon.src).toContain(`/icons/${portrait}/`);
      expect((await request.get(icon.src)).headers()["content-type"]).toBe(icon.type);
    }
  }
});

test("a long call that came while the chat was folded is read to its end once it opens", async ({ page, request }) => {
  await visit(page, "/", /^ホーム/);
  await call(request, "ConsoleService", "Send", { text: "e2e-long-bash", workgroup: "all" });
  await expect(page.locator(".m-peek")).toContainText("確認 1");
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  const card = page.getByTestId("approval");
  await card.getByRole("button", { name: "すべて読む" }).click();
  await expect(card.locator(".asked-text")).toContainText("rm e2e-last");
  await expect(card.getByRole("button", { name: "畳む" })).toBeVisible();
  await card.getByRole("button", { name: "却下" }).click();
  await expect(card).toHaveCount(0);
});

test("the categories of things are within reach of the thumb, and scroll beside the button that adds", async ({ page, request }) => {
  // Enough of them to have a tab whatever the tests before left.
  for (let i = 1; i <= 12; i++) await record(request, "holdings", `楽器の品 ${i}`, { fields: { Category: "楽器" } });
  for (const c of ["書籍", "家電", "工具", "衣類", "家具"]) await record(request, "holdings", `${c}の品`, { fields: { Category: c } });
  await visit(page, "/things", "物");
  const tabs = page.getByRole("navigation", { name: "分類" });
  expect((await tabs.boundingBox())?.y ?? 0).toBeGreaterThan(400);
  await tabs.getByRole("link", { name: "楽器" }).tap();
  await expect(page.locator("[data-record]")).toHaveText(Array<RegExp>(12).fill(/楽器の品/));
  await row(page, "楽器の品").first().getByRole("link").tap();
  await page.getByRole("link", { name: "物へ戻る" }).click();
  await expect(tabs.getByRole("link", { name: "楽器" })).toBeInViewport();
  const add = page.getByRole("button", { name: "物を足す" });
  await add.tap();
  await expect(page.getByRole("dialog")).toBeVisible();
});

test("a lookout keeps its name readable beside its buttons, and goes along with what is said once told to", async ({ page, request }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const r = await call<{ connection: { id: string } }>(request, "ConnectionService", "AddConnection", {
    target: "e2e-hook",
    how: "definition",
    env: "token=e2e",
  });
  const added = await call<{ id: string }>(request, "LookoutService", "AddLookout", { name: "会社の受信箱を見る", connection: r.connection.id });
  try {
    await visit(page, "/settings/lookout", "設定 · 見張り");
    const source = page.getByRole("listitem").filter({ hasText: "会社の受信箱を見る" });
    expect((await source.locator(".lookout-source").boundingBox())?.width ?? 0).toBeGreaterThan(180);
    await source.getByRole("button", { name: "会話に添える" }).tap();
    await expect(page.locator("#selection")).toContainText("見張り 会社の受信箱を見る");
  } finally {
    await call(request, "LookoutService", "RemoveLookout", { id: added.id });
    await call(request, "ConnectionService", "DeleteConnection", { id: r.connection.id });
  }
});

test("talking from a task's page opens the conversation over it, written about the task", async ({ page, request }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const t = await record(request, "tasks", "電話で見積もるタスク");
  await visit(page, `/tasks?id=${t.id}`, "タスク · 電話で見積もるタスク");
  await expect(page.locator("body")).not.toHaveClass(/chat-open/);
  await detail(page).getByRole("button", { name: "話す", exact: true }).tap();
  await expect(page.locator("body")).toHaveClass(/chat-open/);
  await expect(page.locator("#selection")).toContainText(`タスク：電話で見積もるタスク（${t.code}）`);
  const box = page.getByPlaceholder(/に頼む$/);
  await expect.poll(() => whollyOnScreen(page, box)).toBe(true);
  await box.fill("e2e 電話 タスクのこと");
  await page.getByRole("button", { name: "送る", exact: true }).tap();
  await expect(box).toHaveValue("");
  await expect
    .poll(async () => (await call<{ conversation?: string }>(request, "RecordService", "GetRecord", { kind: "tasks", id: t.id })).conversation)
    .toBeTruthy();
});

/** Open the chat on enough messages to read back through, with one of them in the middle in sight. */
async function readBack(page: Page, request: APIRequestContext, name: string) {
  await page.setViewportSize({ width: 390, height: 844 });
  for (let i = 0; i < 12; i++) {
    await call(request, "ConsoleService", "PostMessage", { text: `${name} ${i}\n\n${"長い話。".repeat(30)}` });
  }
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  const list = page.locator("#messages");
  const read = page.getByTestId("message").filter({ hasText: `${name} 5` });
  await expect(page.getByTestId("message").filter({ hasText: `${name} 11` }).locator(".markdown-body")).toBeVisible();
  await expect.poll(() => list.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeLessThan(2);
  await read.evaluate((el) => el.scrollIntoView({ block: "start" }));
  await settled(page);
  return { list, at: async () => Math.round((await read.boundingBox())?.y ?? Number.NaN) };
}

/** Wait until what came has been laid out and drawn. */
function settled(page: Page) {
  return page.evaluate(() => new Promise<void>((done) => setTimeout(() => requestAnimationFrame(() => requestAnimationFrame(() => done())), 300)));
}

/** Change a record, and wait until the conversation has been read again for it. */
async function changeRecord(page: Page, request: APIRequestContext, title: string) {
  await settled(page);
  const read = page.waitForResponse((r) => r.url().endsWith("/ListMessages"));
  await record(request, "memos", title);
  await read;
}

async function reject(page: Page) {
  const card = page.getByTestId("approval");
  await card.getByRole("button", { name: "却下" }).click();
  await expect(card).toHaveCount(0);
}

test("a long call that waits is read as part of the conversation, in one scroll with it", async ({ page, request }) => {
  const root = await call<{ id: string }>(request, "ConsoleService", "PostMessage", { text: "確認のスレッド元" });
  await call(request, "ConsoleService", "PostMessage", { text: "確認のスレッド返信", replyTo: root.id });
  const { list } = await readBack(page, request, "確認の上を読む");
  const asked = await call<{ id: string }>(request, "ConsoleService", "Send", { text: "e2e-long-bash", workgroup: "all", newConversation: true });
  const card = page.getByTestId("approval");
  await card.getByRole("button", { name: "すべて読む" }).click();
  await settled(page);
  await page.screenshot({ path: test.info().outputPath("phone-long-approval.png") });
  await expect(list.getByTestId("approval"), "what waits is part of the conversation").toHaveCount(1);

  const answers = async (when: string) => {
    for (const name of ["承認", "却下"]) {
      await expect(card.getByRole("button", { name, exact: true }), `${name} ${when}`).toBeInViewport({ ratio: 1 });
    }
  };
  await list.evaluate((el) => (el.scrollTop = el.scrollHeight));
  await answers("at the end");
  const end = await card.getByText("元のデータ").boundingBox();
  const refusal = await card.getByRole("button", { name: "却下" }).boundingBox();
  expect((end?.y ?? Number.NaN) + (end?.height ?? Number.NaN), "the end of the call is read above the answers").toBeLessThanOrEqual(refusal?.y ?? Number.NaN);

  await card.evaluate((el) => el.scrollIntoView({ block: "start" }));
  await settled(page);
  await answers("while the head of the call is read");
  await page.screenshot({ path: test.info().outputPath("phone-long-approval-head.png") });
  const stays = async (within: Locator, text: string, replyTo?: string) => {
    await settled(page);
    const head = async () => Math.round((await within.getByTestId("approval").boundingBox())?.y ?? Number.NaN);
    const before = await head();
    await call(request, "ConsoleService", "PostMessage", { text: `${text}\n\n長い話。`, replyTo });
    await expect(within.getByTestId("message").filter({ hasText: text })).toHaveCount(1);
    await settled(page);
    expect(await head(), "what is newly said does not move what waits while it is read").toBe(before);
  };
  await stays(list, "確認を読むあいだの知らせ");

  const first = page.getByTestId("message").filter({ hasText: "確認の上を読む 0" });
  await first.evaluate((el) => el.scrollIntoView({ block: "start" }));
  await expect(first).toBeInViewport();
  await expect(card, "scrolled past, what waits goes with what was said").not.toBeInViewport();

  await list.getByRole("button", { name: "返信 1 件" }).last().tap();
  const thread = page.getByRole("region", { name: "スレッド" });
  await expect(thread.getByTestId("approval"), "a thread laid over the conversation has it too").toHaveCount(1);
  await answers("in a thread");
  await thread.getByTestId("approval").evaluate((el) => el.scrollIntoView({ block: "start" }));
  await stays(thread, "確認を読むあいだの返信", root.id);
  await thread.getByRole("button", { name: "スレッドを閉じる" }).tap();
  await expect(list.getByTestId("approval")).toHaveCount(1);

  await page.getByRole("button", { name: /^話の一覧へ/ }).click();
  await talkList(page).getByRole("listitem").filter({ hasText: "e2e-long-bash" }).first().getByRole("button").first().click();
  await expect(talkSaid(page).getByTestId("approval")).toHaveCount(1);
  await answers("in its own talk");
  await talkSaid(page).getByTestId("approval").evaluate((el) => el.scrollIntoView({ block: "start" }));
  await stays(talkSaid(page), "確認を読むあいだの話の返信", asked.id);
  await reject(page);
});

test("the conversation stays where it is read, whatever comes, and follows again from its end", async ({ page, request }) => {
  const { list, at } = await readBack(page, request, "読み返す");
  const before = await at();
  const still = async (what: string) => {
    await settled(page);
    expect(Math.abs((await at()) - before), what).toBeLessThanOrEqual(1);
  };

  await call(request, "ConsoleService", "PostMessage", { text: "読む間に来た発言" });
  await expect(page.getByTestId("message").filter({ hasText: "読む間に来た発言" }).last()).toBeAttached();
  await still("a message");
  await changeRecord(page, request, "読む間に足したメモ");
  await still("a record");
  await page.getByTestId("message").filter({ hasText: "読み返す 2" }).evaluate((el: HTMLElement) => {
    el.style.minHeight = `${el.offsetHeight + 200}px`;
  });
  await still("a message above that grew, as with an image");
  await call(request, "ConsoleService", "Send", { text: "e2e-bash", workgroup: "all" });
  await expect(page.getByTestId("approval")).toBeVisible();
  await still("a request");
  // Answered from elsewhere: its buttons are at the end, away from what is read.
  const waits = await call<{ approvals: { id: string; status: string }[] }>(request, "ConsoleService", "GetInbox");
  await call(request, "ConsoleService", "AnswerApproval", { id: waits.approvals.find((a) => a.status === "pending")?.id, answer: "APPROVAL_ANSWER_DENY" });
  await expect(page.getByTestId("approval")).toHaveCount(0);
  await still("a request that went");

  const long = page.getByTestId("message").filter({ hasText: "読み返す 5" });
  const end = long.locator(".markdown-body > *").last();
  await end.evaluate((el) => el.scrollIntoView({ block: "start" }));
  await list.evaluate((el) => el.scrollBy(0, 20));
  await settled(page);
  const inside = (await end.boundingBox())?.y ?? Number.NaN;
  await long.locator(".meta").evaluate((el: HTMLElement) => {
    el.style.paddingBottom = "150px";
  });
  await settled(page);
  expect(Math.abs(((await end.boundingBox())?.y ?? Number.NaN) - inside), "the message itself grew above").toBeLessThanOrEqual(1);

  await list.evaluate((el) => el.scrollTo(0, el.scrollHeight));
  await settled(page);
  await call(request, "ConsoleService", "PostMessage", { text: `末尾で来た発言\n\n${"続き。".repeat(60)}` });
  await expect(page.getByTestId("message").filter({ hasText: "末尾で来た発言" }).last().locator(".markdown-body")).toBeVisible();
  await expect.poll(() => list.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeLessThan(2);
});

test("an image opens while writing, and closing it goes back to what is written", async ({ page, request }) => {
  await visit(page, "/", /^ホーム/);
  await sayImage(page, request, "縦長の画像", "縦長.png", { width: 800, height: 4000 });
  await call(request, "ConsoleService", "PostMessage", { text: `縦長の画像のあと\n\n${"続き。".repeat(40)}` });
  const say = page.getByPlaceholder(/に頼む$/);
  await say.focus();
  await say.fill("打ちかけの文字");
  await say.evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(3, 3));
  const opener = page.getByRole("button", { name: "縦長.png を拡大する" });
  await expect.poll(() => opener.locator("img").evaluate((el: HTMLImageElement) => el.naturalWidth)).toBe(800);
  const whole = page.viewportSize()?.height ?? 0;
  const up = () => keyboard(page, { top: 0, height: 500 });
  await up();
  const list = page.locator("#messages");
  await settled(page);
  // Read back less than the keyboard takes, where the list would reach its end without it.
  await opener.evaluate((el) => el.scrollIntoView({ block: "center" }));
  await settled(page);
  const below = await list.evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight);
  expect(below).toBeGreaterThan(40);
  expect(below).toBeLessThan(whole - 500);
  const top = await list.evaluate((el) => el.scrollTop);
  const box = page.getByRole("dialog", { name: "縦長.png" });
  const image = box.getByRole("img", { name: "縦長.png" });
  for (const close of [() => page.touchscreen.tap(10, 400), () => box.getByRole("button", { name: "閉じる" }).tap()]) {
    await opener.tap();
    await expect(box).toBeVisible();
    await expect.poll(() => whollyOnScreen(page, image)).toBe(true);
    await keyboard(page, { top: 0, height: whole });
    await settled(page);
    const size = await image.boundingBox();
    expect((size?.height ?? 0) / (size?.width ?? 1)).toBeCloseTo(5, 1);
    await close();
    await expect(box).toHaveCount(0);
    await expect(say).toBeFocused();
    await expect(say).toHaveValue("打ちかけの文字");
    await expect.poll(() => say.evaluate((el: HTMLTextAreaElement) => [el.selectionStart, el.selectionEnd])).toEqual([3, 3]);
    await settled(page);
    await up();
    await settled(page);
    expect(Math.abs((await list.evaluate((el) => el.scrollTop)) - top)).toBeLessThanOrEqual(1);
  }
});

test("going to another page closes the image, and leaves the conversation folded", async ({ page, request }) => {
  await visit(page, "/", /^ホーム/);
  await tabbar(page).getByRole("link", { name: "タスク" }).click();
  await expectView(page, /^タスク/);
  await sayImage(page, request, "移る前の画像", "移る前.png", { width: 400, height: 300 });
  await page.getByPlaceholder(/に頼む$/).focus();
  await page.getByRole("button", { name: "移る前.png を拡大する" }).tap();
  const box = page.getByRole("dialog", { name: "移る前.png" });
  await expect(box).toBeVisible();
  // Back closes the image, and only that.
  await page.goBack();
  await expect(box).toHaveCount(0);
  await expect(page.getByRole("button", { name: "閉じる" })).toBeVisible();
  await expect(page.getByRole("button", { name: "移る前.png を拡大する" })).toBeVisible();

  // Gone straight to the page before, over the steps the open chat put in the history, the image closes too.
  await page.getByRole("button", { name: "移る前.png を拡大する" }).tap();
  await expect(box).toBeVisible();
  const steps = await page.evaluate(() => (history.state?.["famulen.chat"]?.step ?? 0) as number);
  await page.evaluate((by) => history.go(-1 - by), steps);
  await expectView(page, /^ホーム/);
  await expect(box).toHaveCount(0);
  await expect(page.locator("body")).not.toHaveClass(/chat-open|typing/);
});

test("what is being written keeps the keyboard, its text and its caret, whatever comes", async ({ page, request }) => {
  const { at } = await readBack(page, request, "書きながら");
  const say = page.getByPlaceholder(/に頼む$/);
  await say.focus();
  await keyboard(page, { top: 0, height: 500 });
  await say.fill("打ちかけの文字");
  await say.evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(3, 3));
  await settled(page);
  const before = await at();
  await say.evaluate((el) => {
    el.addEventListener("blur", () => el.setAttribute("data-lost", ""));
  });
  const kept = async (what: string) => {
    await settled(page);
    await expect(say, what).toBeFocused();
    expect(await say.getAttribute("data-lost"), what).toBeNull();
    await expect(say).toHaveValue("打ちかけの文字");
    expect(await say.evaluate((el: HTMLTextAreaElement) => [el.selectionStart, el.selectionEnd])).toEqual([3, 3]);
    await expect(page.locator("#m-tabbar")).toBeHidden();
    expect(Math.abs((await at()) - before), what).toBeLessThanOrEqual(1);
  };

  await call(request, "ConsoleService", "PostMessage", { text: "書く間に来た発言" });
  await expect(page.getByTestId("message").filter({ hasText: "書く間に来た発言" }).last()).toBeAttached();
  await kept("a message");
  await changeRecord(page, request, "書く間に足したメモ");
  await kept("a record");
  await call(request, "ConsoleService", "Send", { text: "e2e-bash", workgroup: "all" });
  await expect(page.getByTestId("approval")).toBeVisible();
  await kept("a request");
  await page.route(/\/(ListMessages|GetInbox|GetPersona)$/, async (r) => {
    await new Promise((done) => setTimeout(done, 1500));
    await r.continue();
  });
  await record(request, "memos", "ゆっくり届くメモ");
  await call(request, "ConsoleService", "PostMessage", { text: "読み直す間に来た発言" });
  await kept("a message while the rest is read again");
  await expect(page.getByTestId("message").filter({ hasText: "読み直す間に来た発言" }).last()).toBeAttached();
  await page.unroute(/\/(ListMessages|GetInbox|GetPersona)$/);
  await page.route(/\/(ListMessages|GetInbox|GetPersona)$/, (r) => r.abort());
  await record(request, "memos", "届かない間に足したメモ");
  await kept("a reload that failed");
  await page.unroute(/\/(ListMessages|GetInbox|GetPersona)$/);
  await changeRecord(page, request, "また届いたメモ");
  await kept("a reload after that");
  await say.evaluate((el) => el.blur());
  await keyboard(page, { top: 0, height: 844 });
  await reject(page);
});

test("what the owner opened in a request stays open while records change", async ({ page, request }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await visit(page, "/", /^ホーム/);
  await call(request, "ConsoleService", "Send", { text: "e2e-long-bash", workgroup: "all" });
  await expect(page.locator(".m-peek")).toContainText("確認 1");
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  const card = page.getByTestId("approval");
  await card.getByRole("button", { name: "すべて読む" }).tap();
  const fold = card.getByRole("button", { name: "畳む" });
  await fold.focus();
  await changeRecord(page, request, "確認を読む間に足したメモ");
  await settled(page);
  await expect(fold).toBeFocused();
  await reject(page);
});

test("what is read far back stays while the conversation, longer than is read at once, is read again", async ({ page, request }) => {
  const post = (text: string) => call(request, "ConsoleService", "PostMessage", { text });
  for (let i = 0; i < 125; i++) await post(`遠い発言 ${i}`);
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  // What is before it is read as it is come near, so it does not stay the first.
  const text = (await page.getByTestId("message").first().locator(".markdown-body").innerText()).trim();
  const oldest = page.getByTestId("message").filter({ hasText: text });
  await page.locator("#messages").evaluate((el) => el.scrollTo(0, 0));
  await settled(page);
  const at = async () => Math.round((await oldest.boundingBox())?.y ?? Number.NaN);
  const before = await at();
  await post("遠くを読む間に来た発言");
  await expect(page.getByTestId("message").filter({ hasText: "遠くを読む間に来た発言" }).last()).toBeAttached();
  await changeRecord(page, request, "遠くを読む間に足したメモ");
  await settled(page);
  await expect(oldest.locator(".markdown-body")).toHaveText(text);
  expect(Math.abs((await at()) - before)).toBeLessThanOrEqual(1);
});

test("what the secretary is doing fits the narrow layout, open and folded", async ({ page, request }) => {
  await visit(page, "/", /^ホーム/);
  letOn("search");
  await page.getByPlaceholder(/に頼む$/).fill("e2e-work を狭い画面で");
  await page.getByRole("button", { name: "送る", exact: true }).click();
  const working = page.getByTestId("working");
  await expect(working).toHaveText("ウェブを調べています…");
  await expect(working).toBeInViewport({ ratio: 1 });
  await page.getByRole("button", { name: "閉じる", exact: true }).click();
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toContainText("ウェブを調べています…");
  letOn("found", "end");
  await expect.poll(async () => (await call(request, "ConsoleService", "GetStatus")).state, { timeout: 15_000 }).toBe("waiting");
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).not.toContainText("調べています");
});

test("on a phone a message is replied to, and its thread is laid over the conversation with the box still at hand", async ({ page, request }) => {
  const root = await call<{ id: string }>(request, "ConsoleService", "PostMessage", { text: "e2e 携帯 元" });
  await call(request, "ConsoleService", "PostMessage", { text: "e2e 携帯 返信", replyTo: root.id });
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  const said = page.locator("#messages").getByTestId("message").filter({ hasText: "e2e 携帯 返信" });
  await said.getByRole("button", { name: "返信", exact: true }).tap();
  await expect(page.getByTestId("replying")).toContainText("e2e 携帯 返信");
  await expect(page.locator("#say")).toBeFocused();
  await page.getByRole("button", { name: "返信をやめる" }).tap();

  await page.getByRole("button", { name: "返信 1 件" }).tap();
  const thread = page.getByRole("region", { name: "スレッド" });
  const over = await page.locator("#messages").boundingBox();
  expect(await thread.boundingBox()).toEqual(over);
  await page.locator("#say").fill("e2e 携帯 スレッドで");
  await page.getByRole("button", { name: "送る", exact: true }).tap();
  await expect(thread.getByTestId("message")).toHaveCount(3);
  await expect.poll(() => whollyOnScreen(page, page.locator("#composer"))).toBe(true);
  // Folded, what is written goes into the conversation again.
  await page.locator(".m-sheetbar").getByRole("button", { name: "閉じる" }).tap();
  await expect(thread).toHaveCount(0);
  await expect(page.getByTestId("replying")).toHaveCount(0);
  await page.getByRole("button", { name: "会話を引き上げる" }).tap();
  await page.getByRole("button", { name: "返信 2 件" }).tap();
  await thread.getByRole("button", { name: "スレッドを閉じる" }).tap();
  await expect(thread).toHaveCount(0);
  await expect.poll(() => said.isVisible()).toBe(true);
});

/** What is pressed, and is given less than 44px by 44px for a finger. Links within a text are as large as the text. */
function tight(page: Page) {
  return page.evaluate(() => {
    const found = new Set<string>();
    const least = 43.5;
    for (const el of document.querySelectorAll<HTMLElement>("button, a, input, select, textarea, summary")) {
      if (!el.checkVisibility({ visibilityProperty: true }) || el.closest("[hidden], .md, p, .sub, .callout, .item-sub:not(:has(> button)), .topbar, .tabs, .sr")) continue;
      // An event is as tall as it is long, and a mark of a chart as it is much.
      if (el.matches(".ev, .allday, .month-date, .week-date, .night, .usage-column, [data-part=hidden-input], [type=hidden], [type=file], .sr")) continue;
      let { width, height } = el.getBoundingClientRect();
      if (width <= 1 || height <= 1) continue;
      const around = el.closest("label")?.getBoundingClientRect();
      if (around) [width, height] = [Math.max(width, around.width), Math.max(height, around.height)];
      const row = el.matches(".item-pick") ? el.closest(".item, .home-ev")?.getBoundingClientRect() : undefined;
      if (row) [width, height] = [row.width, row.height];
      const more = getComputedStyle(el, "::after");
      if (more.content !== "none" && more.position === "absolute") {
        width -= Math.min(0, Number.parseFloat(more.left)) + Math.min(0, Number.parseFloat(more.right));
        height -= Math.min(0, Number.parseFloat(more.top)) + Math.min(0, Number.parseFloat(more.bottom));
      }
      if (width < least || height < least) found.add(`${Math.round(width)}x${Math.round(height)} .${el.className} ${(el.getAttribute("aria-label") ?? el.textContent ?? "").trim().slice(0, 16)}`);
    }
    return [...found];
  });
}

test("what is pressed is large enough for a finger", async ({ page, request }) => {
  test.setTimeout(120_000);
  const task = await record(request, "tasks", "指で押す仕事", { labels: ["指"], fields: { Priority: "high", Due: "2026-12-01" } });
  await record(request, "holdings", "指で押す物", { labels: ["指"], fields: { Category: "機器" } });
  const faults: { [path: string]: string[] } = {};
  for (const path of ["/", "/calendar", "/tasks", `/tasks?id=${task.id}`, "/tasks?tab=delegated", "/memos", "/parties", "/things", "/memory", "/memory/core", "/more", "/settings/menu", "/settings/look", "/settings", "/settings/workgroups", "/settings/services"]) {
    await page.goto(path);
    await expect(page.locator("#composer .view")).not.toBeEmpty();
    const found = await tight(page);
    if (found.length > 0) faults[path] = found;
  }
  await call(request, "ConsoleService", "Send", { text: "指で押す話 e2e-bash", workgroup: "all" });
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  const card = page.getByTestId("approval");
  await expect(card).toBeVisible();
  const found = await tight(page);
  if (found.length > 0) faults.conversation = found;
  await card.getByRole("button", { name: "却下" }).click();
  await expect(card).toHaveCount(0);
  expect(faults).toEqual({});
});

test("an account's limits fit the narrow layout, one under another", async ({ page }) => {
  await visit(page, "/settings/models", /登録したモデル/);
  const limits = page.getByRole("group", { name: "アカウントの利用上限" });
  await expect(limits.getByRole("meter")).toHaveCount(3);
  const width = page.viewportSize()?.width ?? 0;
  // Measured at once: limits read again draw the gauges anew, and one
  // measured apart from the others may be gone by then.
  const boxes = await limits
    .locator(".model-limit")
    .evaluateAll((all) => all.map((e) => e.getBoundingClientRect()).map(({ x, y, width, height }) => ({ x, y, width, height })));
  expect(boxes).toHaveLength(3);
  for (const box of boxes) {
    expect(box.x >= 0 && box.x + box.width <= width, "within the screen's width").toBe(true);
  }
  const [a, b] = boxes;
  expect(b.y >= a.y + a.height, "the second under the first").toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
});

type Point = { x: number; y: number };

/** Move a finger from one point to another in steps, and lift it unless told to keep it down: then what moves it on is given back, to be let go once it is lifted. */
async function drag(page: Page, from: Point, to: Point, { steps = 10, lift = true } = {}) {
  const cdp = await page.context().newCDPSession(page);
  const at = (p: Point) => [{ x: p.x, y: p.y }];
  await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: at(from) });
  for (let i = 1; i <= steps; i++) {
    const p = { x: from.x + ((to.x - from.x) * i) / steps, y: from.y + ((to.y - from.y) * i) / steps };
    await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: at(p) });
  }
  if (!lift) return cdp;
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await cdp.detach();
  return undefined;
}

async function middleOf(page: Page, selector: string): Promise<Point> {
  const box = await page.locator(selector).boundingBox();
  if (!box) throw new Error(`no ${selector}`);
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

/** Begin a conversation that the secretary answers at length, and then with `last`, and open it from the list. */
async function openLong(
  page: Page,
  request: APIRequestContext,
  title: string,
  { answers = 8, last = `${title} の終わり`, open = "", at = ["/", /^ホーム/] as [string, RegExp] } = {},
) {
  const begun = await call<{ id: string }>(request, "ConsoleService", "Send", { text: title, workgroup: "all", newConversation: true });
  await expect.poll(async () => (await call<{ state: string }>(request, "ConsoleService", "GetStatus")).state, { timeout: 20_000 }).not.toBe("running");
  for (let i = 0; i < answers; i++) await call(request, "ConsoleService", "PostMessage", { text: `${title} の答え ${i}\n\n${"長い答え。".repeat(40)}`, replyTo: begun.id });
  await call(request, "ConsoleService", "PostMessage", { text: last, open, replyTo: begun.id });
  await visit(page, ...at);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  await page.getByRole("button", { name: /^話の一覧へ/ }).click();
  await talkList(page).getByRole("listitem").filter({ hasText: title }).getByRole("button").first().click();
  await expect(talkSaid(page).getByTestId("message")).toHaveCount(answers + 2);
  return begun.id;
}

/** What a swipe left, once it has come to rest. */
async function rested(page: Page) {
  await expect(page.locator(".chat.swiping")).toHaveCount(0);
}

const talkList = (page: Page) => page.getByRole("region", { name: "話の一覧" });
const talkSaid = (page: Page) => page.getByRole("log", { name: "この話の発言" });

declare global {
  interface Window {
    /** Whether each touch move a test watches was kept from scrolling. */
    held?: boolean[];
  }
}

/** Whether the touch moves that come after this were let go on to scroll something. */
async function watchTouches(page: Page) {
  await page.evaluate(() => {
    window.held = [];
    window.addEventListener("touchmove", (e) => window.held?.push(e.defaultPrevented), { passive: true });
  });
  return {
    held: () => page.evaluate(() => window.held ?? []),
    clear: () => page.evaluate(() => void (window.held = [])),
  };
}

test("the page behind the open chat neither scrolls nor shows, and is where it was once the chat closes", async ({ page, request }) => {
  await openLong(page, request, "e2e 裏の頁");
  await page.getByRole("button", { name: "閉じる" }).click();
  // The page is made long enough to scroll, and scrolled.
  await page.locator("#pane").evaluate((el) => {
    el.style.paddingBottom = "4000px";
    el.scrollTop = 600;
  });
  const behind = () => page.evaluate(() => ({ pane: document.getElementById("pane")?.scrollTop, page: document.scrollingElement?.scrollTop }));
  const before = await behind();
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  await expect(talkSaid(page)).toBeVisible();
  await expect(page.locator("#main")).toBeHidden();
  const touches = await watchTouches(page);

  // On what does not scroll — the head, the box, and what is said once it is at its end — no move scrolls anything.
  // The head is pulled down to close, so it is only pushed up.
  const head = await middleOf(page, ".talk-head .talk-name");
  await drag(page, head, { x: head.x, y: Math.max(0, head.y - 200) });
  const box = await middleOf(page, "#composer .view");
  await drag(page, box, { x: box.x, y: box.y + 200 });
  await drag(page, box, { x: box.x, y: box.y - 200 });
  const said = await middleOf(page, ".talk-said");
  await expect.poll(() => talkSaid(page).evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeLessThan(2);
  await touches.clear();
  await drag(page, said, { x: said.x, y: said.y - 200 });
  expect(await touches.held()).toContain(true);
  expect(await behind()).toEqual(before);

  // What is said still scrolls back, and to its top.
  await touches.clear();
  await drag(page, { x: said.x, y: said.y - 150 }, { x: said.x, y: said.y + 150 });
  expect((await touches.held())[0]).toBe(false);
  await expect.poll(() => talkSaid(page).evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)).toBeGreaterThan(100);
  // What the fling left running has stopped before it is put at its top.
  const still = () =>
    talkSaid(page).evaluate((el) => new Promise<boolean>((done) => {
      const top = el.scrollTop;
      requestAnimationFrame(() => requestAnimationFrame(() => done(el.scrollTop === top)));
    }));
  await expect.poll(still).toBe(true);
  await talkSaid(page).evaluate((el) => void (el.scrollTop = 0));
  await expect.poll(() => talkSaid(page).evaluate((el) => el.scrollTop)).toBe(0);
  await touches.clear();
  await drag(page, said, { x: said.x, y: said.y + 200 });
  expect(await touches.held()).toContain(true);

  // So does the list, short as it is.
  await page.getByRole("button", { name: /^話の一覧へ/ }).click();
  await expect(talkList(page)).toBeVisible();
  expect(await behind()).toEqual(before);
  const list = await middleOf(page, ".talk-list");
  await touches.clear();
  await drag(page, list, { x: list.x, y: list.y + 200 });
  expect(await touches.held()).toContain(true);
  expect(await behind()).toEqual(before);

  await page.getByRole("button", { name: "閉じる" }).click();
  await expect(page.locator("#main")).toBeVisible();
  expect(await behind()).toEqual(before);
});

test("a conversation goes back to the list with a swipe to the right, under the finger", async ({ page, request }) => {
  await openLong(page, request, "e2e 滑らせる話");
  const said = await middleOf(page, ".talk-said");
  const width = page.viewportSize()?.width ?? 400;

  // Held halfway, the list shows beneath, and going back the way it came leaves the conversation open.
  const cdp = await drag(page, said, { x: said.x + 120, y: said.y }, { lift: false });
  if (!cdp) throw new Error("the finger was lifted");
  await expect(talkList(page)).toBeVisible();
  const moved = await page.locator(".talk-said").boundingBox();
  expect(moved?.x).toBeGreaterThan(80);
  for (let i = 1; i <= 10; i++) await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: said.x + 120 - 12 * i, y: said.y }] });
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await cdp.detach();
  await expect(talkList(page)).toHaveCount(0);
  await expect.poll(async () => (await page.locator(".talk-said").boundingBox())?.x).toBe(0);

  // Up and down, and a little to the side, it only scrolls.
  await drag(page, said, { x: said.x + 30, y: said.y + 200 });
  await rested(page);
  await expect(talkSaid(page)).toBeVisible();
  await expect(talkList(page)).toHaveCount(0);

  // The browser's own swipe from the edge is left to it.
  await drag(page, { x: 4, y: said.y }, { x: width * 0.8, y: said.y });
  await rested(page);
  await expect(talkSaid(page)).toBeVisible();

  await drag(page, { x: 40, y: said.y }, { x: 40 + width * 0.6, y: said.y });
  await expect(talkList(page)).toBeVisible();
  await expect(talkSaid(page)).toHaveCount(0);
  await expect(page.getByRole("button", { name: "閉じる" })).toBeVisible();

  // That was one step back: the next closes the chat, on the same page.
  await page.goBack();
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
  await expectView(page, /^ホーム/);
});

test("a conversation swiped and brought back is read where it was, the list beneath it filling the room it leaves", async ({ page, request }) => {
  await openLong(page, request, "e2e 滑らせて戻す話");
  const read = () => talkSaid(page).evaluate((el) => el.scrollTop);
  const before = await read();
  expect(before).toBeGreaterThan(100);
  const said = await middleOf(page, ".talk-said");
  const cdp = await drag(page, said, { x: said.x + 120, y: said.y }, { lift: false });
  if (!cdp) throw new Error("the finger was lifted");
  await expect(talkList(page)).toBeVisible();
  expect(await read()).toBe(before);
  // The list stands where the head and what is said stand, under them, from the head's top to the box.
  const [head, list, box] = await Promise.all([".talk-head", ".talk-list", "#composer"].map((s) => page.locator(`.chat > ${s}`).boundingBox()));
  expect(list?.y).toBeCloseTo(head?.y ?? -1, 0);
  expect((list?.y ?? 0) + (list?.height ?? 0)).toBeLessThanOrEqual((box?.y ?? 0) + 1);
  expect(list?.height).toBeGreaterThan(300);
  await cdp.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: said.x, y: said.y }] });
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await cdp.detach();
  await rested(page);
  await expect(talkList(page)).toHaveCount(0);
  expect(await read()).toBe(before);
});

test("a swipe in a conversation leaves alone what scrolls sideways and what is being written", async ({ page, request }) => {
  const title = "e2e 横に動く話";
  await openLong(page, request, title, { answers: 1, last: `横に長い\n\n\`\`\`\n${"wide ".repeat(80)}\n\`\`\`` });
  // Whatever holds the code and scrolls it sideways.
  await talkSaid(page).evaluate((said) => {
    const wide = [...said.querySelectorAll<HTMLElement>("pre, pre *, pre ~ *, .markdown-body *")].find(
      (el) => el.scrollWidth > el.clientWidth + 1 && /auto|scroll/.test(getComputedStyle(el).overflowX),
    );
    if (!wide) throw new Error("nothing scrolls sideways");
    wide.dataset.testid = "wide";
  });
  const code = talkSaid(page).getByTestId("wide");
  await code.evaluate((el) => void (el.scrollLeft = 200));
  expect(await code.evaluate((el) => el.scrollLeft)).toBe(200);
  const box = await code.boundingBox();
  if (!box) throw new Error("no code");
  const from = { x: box.x + 40, y: box.y + box.height / 2 };
  await drag(page, from, { x: from.x + 150, y: from.y });
  await rested(page);
  await expect(talkSaid(page)).toBeVisible();
  expect(await code.evaluate((el) => el.scrollLeft)).toBeLessThan(200);

  const say = page.getByPlaceholder(/に頼む$/);
  await say.fill("書いているところ");
  const at = await middleOf(page, "#say");
  await drag(page, { x: at.x - 100, y: at.y }, { x: at.x + 100, y: at.y });
  await rested(page);
  await expect(talkSaid(page)).toBeVisible();
  await expect(say).toHaveValue("書いているところ");
});

test("the browser's back goes from a conversation to the list, then folds the chat, without leaving the page", async ({ page, request }) => {
  await openLong(page, request, "e2e 戻る話", { answers: 1 });
  const url = page.url();
  await page.goBack();
  await expect(talkList(page)).toBeVisible();
  await expect(page.getByRole("button", { name: "閉じる" })).toBeVisible();
  await page.goBack();
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
  expect(page.url()).toBe(url);

  // Opened again on the conversation, the list still comes first on the way back.
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  await talkList(page).getByRole("listitem").filter({ hasText: "e2e 戻る話" }).getByRole("button").first().click();
  await page.getByRole("button", { name: "閉じる" }).click();
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  await expect(talkSaid(page)).toBeVisible();
  await page.goBack();
  await expect(talkList(page)).toBeVisible();

  // Closed by its button, the chat leaves nothing behind for back to undo.
  await page.getByRole("button", { name: "閉じる" }).click();
  const marked = () => page.evaluate(() => history.state?.["famulen.chat"] ?? null);
  await expect.poll(marked).toBeNull();
  await page.locator("#m-tabbar").getByRole("link", { name: "タスク" }).click();
  await expectView(page, /^タスク/);
  await page.goBack();
  await expectView(page, /^ホーム/);
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
  await expect.poll(marked).toBeNull();
});

test("left for another page with the chat open, back comes to that page with the chat as it was", async ({ page, request }) => {
  await openLong(page, request, "e2e 離れる話", { answers: 1 });
  await page.goto("/tasks");
  await expectView(page, /^タスク/);
  await page.goBack();
  await expectView(page, /^ホーム/);
  await expect(talkSaid(page)).toContainText("e2e 離れる話 の終わり");
  await page.goBack();
  await expect(talkList(page)).toBeVisible();
  await page.goBack();
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
});

test("a tab pressed with the chat open goes to its page, back comes to the chat as it was, and forward to the page again", async ({ page, request }) => {
  await openLong(page, request, "e2e タブで移る話", { answers: 1 });
  await tabbar(page).getByRole("link", { name: "タスク" }).click();
  await expectView(page, /^タスク/);
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
  expect(await page.evaluate(() => history.state?.["famulen.chat"] ?? null)).toBeNull();
  await page.goBack();
  await expectView(page, /^ホーム/);
  await expect(talkSaid(page)).toContainText("e2e タブで移る話 の終わり");
  await page.goForward();
  await expectView(page, /^タスク/);
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();

  // Gone back over all the chat's steps, forward goes over them again on the way to the page.
  await page.goBack();
  await page.goBack();
  await page.goBack();
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
  await page.goForward();
  await expect(talkList(page)).toBeVisible();
  await page.goForward();
  await expect(talkSaid(page)).toBeVisible();
  await page.goForward();
  await expectView(page, /^タスク/);
});

/** The chat is folded, and the page it was over shows. */
async function folded(page: Page) {
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
  await expect(page.locator("#main")).toBeVisible();
}

test("a link in a conversation to a record of the page open folds the chat over it, and back comes to the chat as it was", async ({ page, request }) => {
  const task = await record(request, "tasks", "e2e 会話から開く仕事");
  const title = "e2e 同じ頁へのリンク";
  await openLong(page, request, title, { answers: 1, last: `これ: [[records/tasks/${task.id}|会話から開く仕事]]`, at: ["/tasks", /^タスク/] });
  const url = page.url();
  await talkSaid(page).locator(".md-link", { hasText: "会話から開く仕事" }).click();
  await folded(page);
  await expect(detail(page)).toContainText("e2e 会話から開く仕事");
  expect(new URL(page.url()).searchParams.get("id")).toBe(task.id);
  await expect.poll(() => page.evaluate(() => history.state?.["famulen.chat"] ?? null)).toBeNull();

  await page.goBack();
  expect(page.url()).toBe(url);
  await expect(talkSaid(page)).toContainText("会話から開く仕事");
  await page.goForward();
  await folded(page);
  await expect(detail(page)).toContainText("e2e 会話から開く仕事");

  // The same link once there folds the chat as its button does, and leaves no entry behind.
  const there = page.url();
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  await talkSaid(page).locator(".md-link", { hasText: "会話から開く仕事" }).click();
  await folded(page);
  await expect.poll(() => page.evaluate(() => history.state?.["famulen.chat"] ?? null)).toBeNull();
  expect(page.url()).toBe(there);
  await page.goBack();
  expect(page.url()).toBe(url);
  await expect(talkSaid(page)).toContainText("会話から開く仕事");
  await page.goForward();
  await folded(page);
});

test("a link in a conversation to a record of another page, and the button that shows a section, fold the chat on that page, which back and forward go between", async ({ page, request }) => {
  const memo = await record(request, "memos", "e2e 会話から開くメモ");
  await openLong(page, request, "e2e 別の頁へのリンク", { answers: 1, last: `[[records/memos/${memo.id}|会話から開くメモ]]`, open: "task" });
  await talkSaid(page).locator(".md-link", { hasText: "会話から開くメモ" }).click();
  await folded(page);
  await expect(detail(page)).toContainText("e2e 会話から開くメモ");
  await page.goBack();
  await expectView(page, /^ホーム/);
  await expect(talkSaid(page)).toContainText("会話から開くメモ");
  await page.goForward();
  await folded(page);
  await expect(detail(page)).toContainText("e2e 会話から開くメモ");

  await page.goBack();
  await talkSaid(page).getByRole("link", { name: "タスクで見る" }).click();
  await expectView(page, /^タスク/);
  await folded(page);
  await page.goBack();
  await expectView(page, /^ホーム/);
  await expect(talkSaid(page)).toContainText("会話から開くメモ");
  await page.goForward();
  await expectView(page, /^タスク/);
  await folded(page);
});

test("a record named shortly in a conversation, by code or by title, opens at a tap", async ({ page, request }) => {
  const task = await record(request, "tasks", "e2e 短い形の仕事");
  const memo = await record(request, "memos", "e2e 短い形のメモ");
  await openLong(page, request, "e2e 短い形のリンク", { answers: 1, last: `[[${task.code}]] と [[e2e 短い形のメモ]] と [[task-000000]]\n\n| 件 | 状態 |\n| --- | --- |\n| [[${task.code}]] | 着手 |` });
  const said = talkSaid(page).getByTestId("message").last();
  await expect(said.locator(".md-link-missing")).toHaveText("task-000000");
  await expect(said.locator(".md-link-missing")).toHaveCSS("text-decoration-line", "line-through");
  await expect(said.locator("td")).toHaveText(["e2e 短い形の仕事", "着手"]);

  await said.locator(".md-link", { hasText: "e2e 短い形の仕事" }).first().tap();
  await folded(page);
  await expect(detail(page)).toContainText("e2e 短い形の仕事");
  expect(new URL(page.url()).searchParams.get("id")).toBe(task.id);

  await page.goBack();
  await said.locator(".md-link", { hasText: "e2e 短い形のメモ" }).tap();
  await folded(page);
  await expect(detail(page)).toContainText("e2e 短い形のメモ");
  expect(new URL(page.url()).searchParams.get("id")).toBe(memo.id);
});

test("a link that came to an open conversation follows the record made after it", async ({ page, request }) => {
  const begun = await openLong(page, request, "e2e あとからのリンク", { answers: 1 });
  await call(request, "ConsoleService", "PostMessage", { text: "[[e2e あとから作る件]]", replyTo: begun });
  const said = talkSaid(page).getByTestId("message").last();
  await expect(said.locator(".md-link-missing")).toHaveText("e2e あとから作る件");

  const memo = await record(request, "memos", "e2e あとから作る件");
  await expect(said.locator(".md-link-missing")).toHaveCount(0);
  await said.locator(".md-link", { hasText: "e2e あとから作る件" }).tap();
  await folded(page);
  expect(new URL(page.url()).searchParams.get("id")).toBe(memo.id);
});

test("the tab of the page open, pressed with the chat open, folds the chat on that page", async ({ page, request }) => {
  await openLong(page, request, "e2e 今の頁のタブ", { answers: 1 });
  const url = page.url();
  await tabbar(page).getByRole("link", { name: "ホーム" }).click();
  await folded(page);
  expect(page.url()).toBe(url);
  await expect.poll(() => page.evaluate(() => history.state?.["famulen.chat"] ?? null)).toBeNull();

  // Within a page, its tab goes back to the page's own list.
  const task = await record(request, "tasks", "e2e タブで戻る仕事");
  await visit(page, `/tasks?id=${task.id}`, /^タスク/);
  await expect(detail(page)).toContainText("e2e タブで戻る仕事");
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  await expect(page.locator("#main")).toBeHidden();
  await tabbar(page).getByRole("link", { name: "タスク" }).click();
  await folded(page);
  await expect.poll(() => new URL(page.url()).search).toBe("");
});

test("the page read again with a conversation open shows it open, and back still goes to the list and folds the chat", async ({ page, request }) => {
  await openLong(page, request, "e2e 読み直す話", { answers: 1 });
  await page.reload();
  await expectView(page, /^ホーム/);
  await expect(talkSaid(page)).toContainText("e2e 読み直す話 の終わり");
  await page.goBack();
  await expect(talkList(page)).toBeVisible();
  await page.goBack();
  await expect(page.getByRole("button", { name: "会話を引き上げる" })).toBeVisible();
});

test("a run is read on a phone, its output and its plan one at a time", async ({ page, request }) => {
  test.setTimeout(90_000);
  await call(request, "WorkerService", "SetWorkerSettings", { slots: 2, paused: false });
  const t = await call<{ id: string }>(request, "WorkerService", "DelegateTask", { title: "電話で見る", request: "e2e-plan", runner: "direct" });
  let run = "";
  await expect
    .poll(async () => {
      const listed = await call<{ queue?: { task: string; run?: { id: string } }[] }>(request, "WorkerService", "ListDelegated", {});
      run = listed.queue?.find((q) => q.task === t.id)?.run?.id ?? "";
      return run;
    }, { timeout: 30_000 })
    .not.toBe("");
  await page.goto(`/runs/${run}`);
  const output = page.getByRole("region", { name: "出力" });
  await expect(output).toContainText("まず読む");
  await expect(page.getByRole("list", { name: "予定" })).toBeHidden();
  await page.screenshot({ path: test.info().outputPath("phone-stream.png") });
  await page.getByRole("radiogroup", { name: "見るもの" }).getByText("段取り").click();
  await expect(page.getByRole("list", { name: "予定" })).toContainText("書く");
  await expect(page.locator(".run-plan")).toContainText("覚え書きから自動で読んだ段取り");
  await expect(output).toBeHidden();
  await page.screenshot({ path: test.info().outputPath("phone-plan.png") });
  letOn("written");
});

test("an answer tapped again and again while it is sent goes once", async ({ page, request }) => {
  await call(request, "ConsoleService", "Send", { text: "指で二度押す話 e2e-bash", workgroup: "all" });
  await visit(page, "/", /^ホーム/);
  await page.getByRole("button", { name: "会話を引き上げる" }).click();
  const card = page.getByTestId("approval");
  await expect(card).toBeVisible({ timeout: 30_000 });
  const sent = await holdBack(page, "AnswerApproval");
  const deny = card.getByRole("button", { name: "却下" });
  await deny.tap();
  await expect(deny).toBeDisabled();
  await expect(card.getByRole("button", { name: "承認", exact: true })).toBeDisabled();
  await deny.tap({ force: true });
  await sent.arrived(1);
  sent.letGo();
  await expect(card).toHaveCount(0);
  expect(sent.calls).toBe(1);
});
