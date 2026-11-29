import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import { type APIRequestContext, expect, type Page, test } from "@playwright/test";
import type { Input } from "~/g2/even";
import { call, record, tellUnasked } from "./support";

type Shown = { name: string; level: number; text: string };

/** Glasses that remember what they were told to show, and take what the test does on them. */
type FakeGlasses = {
  boxes: Shown[];
  rebuilds: number;
  microphone: boolean;
  left: number;
  emit(input: Input): void;
};

declare global {
  interface Window {
    fake: FakeGlasses;
  }
}

/** What the voice's model hears next; it hears nothing else. */
const voice = { next: "" };
let endpoint = "";

test.beforeAll(async () => {
  const server = createServer((req, res) => {
    req.resume();
    req.on("end", () => {
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify({ text: voice.next }));
    });
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  endpoint = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`;
});

async function wear(page: Page) {
  await page.addInitScript(() => {
    let listener: (input: Input) => void = () => {};
    type Layout = { textObject: { containerName: string; textColor: number; content: string }[] };
    const fake: FakeGlasses = { boxes: [], rebuilds: 0, microphone: false, left: 0, emit: (input) => listener(input) };
    const put = (layout: Layout) => {
      fake.rebuilds++;
      fake.boxes = layout.textObject.map((t) => ({ name: t.containerName, level: t.textColor, text: t.content }));
      return Promise.resolve(true);
    };
    window.fake = fake;
    window.famulenGlasses = {
      create: put,
      rebuild: put,
      text: (_id: number, name: string, content: string) => {
        const box = fake.boxes.find((b) => b.name === name);
        if (box) box.text = content;
        return Promise.resolve(true);
      },
      image: () => Promise.resolve(true),
      microphone: (on: boolean) => {
        fake.microphone = on;
        return Promise.resolve(true);
      },
      leave: () => {
        fake.left++;
        return Promise.resolve();
      },
      onInput: (l: (input: Input) => void) => {
        listener = l;
      },
    };
  });
  await page.goto("/g2");
  await expect(page.getByTestId("g2-state")).toHaveText("眼鏡に出している");
}

/** Everything on the glasses' screen, box by box. */
const screen = (page: Page) => page.evaluate(() => window.fake.boxes.map((b) => b.text).join("\n"));
/** The brightest words on the glasses' screen below its top. */
const bright = (page: Page) =>
  page.evaluate(() =>
    window.fake.boxes
      .filter((b) => b.level === 4)
      .map((b) => b.text)
      .join("\n"),
  );

type Gesture = "up" | "down" | "tap" | "double" | "long";

const act = (page: Page, kind: Gesture) => page.evaluate((kind) => window.fake.emit({ kind }), kind);

/** Speak for `loud` milliseconds, then keep quiet for `quiet`, in the glasses' frames of 100 ms. */
async function speak(page: Page, loud: number, quiet: number) {
  await page.evaluate(
    ({ loud, quiet }) => {
      const frame = (on: boolean) => {
        const pcm = new Uint8Array(3200);
        const view = new DataView(pcm.buffer);
        for (let i = 0; i < 1600; i++) view.setInt16(i * 2, on ? Math.round(Math.sin(i / 4) * 9000) : 0, true);
        return pcm;
      };
      for (let t = 0; t < loud; t += 100) window.fake.emit({ kind: "sound", pcm: frame(true) });
      for (let t = 0; t < quiet; t += 100) window.fake.emit({ kind: "sound", pcm: frame(false) });
    },
    { loud, quiet },
  );
}

async function giveTheVoiceAModel(request: APIRequestContext) {
  const model = await call<{ id: string }>(request, "ModelService", "RegisterModel", {
    name: "e2e whisper",
    kind: "MODEL_KIND_TRANSCRIBE",
    model: "whisper-1",
    endpoint,
  });
  await call(request, "ModelService", "AssignRole", { role: "ROLE_VOICE", model: model.id });
}

type Message = { text: string; origin?: string; who?: string; id: string; conversation?: string };

async function messages(request: APIRequestContext): Promise<Message[]> {
  return (await call<{ messages?: Message[] }>(request, "ConsoleService", "ListMessages", { workgroup: "all", limit: 50 })).messages ?? [];
}

test.describe.configure({ mode: "serial" });

/** Move the selection until the brightest words hold `label`, down first, then up. */
async function pick(page: Page, label: string) {
  for (const way of ["down", "up"] as const) {
    for (let i = 0; i < 40; i++) {
      const now = await bright(page);
      if (now.includes(label)) return;
      await act(page, way);
      const moved = await expect
        .poll(() => bright(page), { timeout: 1_500 })
        .not.toBe(now)
        .then(() => true)
        .catch(() => false);
      if (!moved) break;
    }
  }
  expect(await bright(page)).toContain(label);
}

type Inbox = { approvals?: { id: string; status: string }[] };

/** Approvals the glasses are told wait, and the answers they send for them. */
async function holdApprovals(page: Page, approvals: Record<string, unknown>[]) {
  const answers: { id: string; answer: string; replies?: string[] }[] = [];
  await page.route(/\/GetInbox$/, (route) => route.fulfill({ json: { approvals: approvals.map((a) => ({ status: "pending", createdAt: "1700000000", ...a })) } }));
  await page.route(/\/AnswerApproval$/, (route) => {
    answers.push(route.request().postDataJSON());
    return route.fulfill({ json: {} });
  });
  return answers;
}

const asksToMerge = { id: "901", tool: "mcp__gh__merge", deed: "e2e PR をマージする", summary: "e2e 全部通っている", input: "{}", conversation: "0" };

test("speaking says why nothing can be heard while the voice has no model", async ({ page }) => {
  await wear(page);
  await act(page, "long");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(true);
  await speak(page, 800, 1600);
  await expect.poll(() => screen(page)).toContain("声の聞き取りのモデルが選ばれていない");
  expect(await page.evaluate(() => window.fake.microphone)).toBe(false);
});

test("what is said aloud reaches the secretary from the Even G2, and its answer is shown bright", async ({ page, request }) => {
  await giveTheVoiceAModel(request);
  await wear(page);
  await pick(page, "会話");
  await act(page, "tap");
  await pick(page, "新しい話");
  await act(page, "tap");

  voice.next = "e2e 眼鏡 15 分遅れるって伝えて";
  await act(page, "long");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(true);
  await speak(page, 2500, 1600);
  await expect.poll(async () => (await messages(request)).find((m) => m.text === voice.next)?.origin).toBe("Even G2");
  expect(await page.evaluate(() => window.fake.microphone)).toBe(false);
  await expect.poll(() => screen(page)).toContain(voice.next);

  const asked = (await messages(request)).find((m) => m.text === voice.next);
  await call(request, "ConsoleService", "PostMessage", { text: "e2e 眼鏡 先方に伝えました", replyTo: asked?.id });
  await expect.poll(() => bright(page)).toContain("e2e 眼鏡 先方に伝えました");
});

test("a tap never starts listening, on the inbox or in the conversation", async ({ page }) => {
  await wear(page);
  await pick(page, "会話");
  await act(page, "tap");
  await act(page, "tap");
  await act(page, "tap");
  await expect.poll(() => screen(page)).not.toContain("タップで送る");
  expect(await page.evaluate(() => window.fake.microphone)).toBe(false);
});

test("a long press listens, and a double tap stops listening and sends nothing", async ({ page, request }) => {
  await wear(page);
  const before = (await messages(request)).length;
  await act(page, "long");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(true);
  await expect.poll(() => screen(page)).toContain("ダブルタップでやめる");
  await act(page, "double");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(false);
  expect((await messages(request)).length).toBe(before);
  expect(await page.evaluate(() => window.fake.left)).toBe(0);
  await expect.poll(() => screen(page)).toContain("受信箱");
});

test("the glasses open on the inbox, a double tap goes back to it and then asks to leave", async ({ page, request }) => {
  await record(request, "tasks", "e2e 眼鏡 請求書を締めて送る", { fields: { Status: "pending" } });
  await wear(page);
  await expect.poll(() => screen(page)).toContain("受信箱");
  await pick(page, "タスク");
  await act(page, "tap");
  await expect.poll(() => screen(page)).toContain("e2e 眼鏡 請求書");
  await act(page, "double");
  await expect.poll(() => screen(page)).toContain("受信箱");
  expect(await page.evaluate(() => window.fake.left)).toBe(0);
  await act(page, "double");
  await expect.poll(() => page.evaluate(() => window.fake.left)).toBe(1);
});

test("a task is finished from the glasses", async ({ page, request }) => {
  const task = await record(request, "tasks", "e2e 眼鏡 挨拶状の宛先をまとめる", { fields: { Status: "pending" } });
  await wear(page);
  await pick(page, "タスク");
  await act(page, "tap");
  await pick(page, "e2e 眼鏡 挨拶状の宛先をまとめる");
  await act(page, "tap");
  await expect.poll(() => bright(page)).toContain("済にする");
  await act(page, "tap");
  await expect
    .poll(async () => {
      const got = await call<{ fields?: { name: string; value: string }[] }>(request, "RecordService", "GetRecord", { kind: "tasks", id: task.id });
      return got.fields?.find((f) => f.name === "Status")?.value;
    })
    .toBe("done");
});

test("what waits for an answer is first in the inbox, shown whole, and denied with two taps", async ({ page, request }) => {
  await call(request, "ConsoleService", "Send", { text: "e2e 眼鏡 e2e-asks", workgroup: "all", newConversation: true });
  const pending = async () => (await call<Inbox>(request, "ConsoleService", "GetInbox")).approvals?.find((a) => a.status === "pending")?.id;
  await expect.poll(pending, { timeout: 20_000 }).toBeTruthy();
  const id = await pending();
  const waiting = async () => (await call<Inbox>(request, "ConsoleService", "GetInbox")).approvals?.some((a) => a.id === id) ?? false;
  const sent: { id: string; answer: string }[] = [];
  page.on("request", (r) => {
    if (r.url().endsWith("/AnswerApproval")) sent.push(r.postDataJSON());
  });
  await wear(page);
  await expect.poll(() => bright(page)).toContain("確認");
  await act(page, "tap");
  await expect.poll(() => screen(page)).toContain("ls");
  await expect.poll(() => bright(page)).toContain("許可");
  // Allowed, the call would be let through once more for whichever test asks next.
  await act(page, "down");
  await expect.poll(() => bright(page)).toContain("却下");
  await act(page, "tap");
  await expect.poll(() => bright(page)).toContain("もう一度タップ");
  expect(await waiting()).toBe(true);
  expect(sent).toEqual([]);
  await act(page, "tap");
  await expect.poll(waiting).toBe(false);
  expect(sent).toEqual([{ id, answer: "APPROVAL_ANSWER_DENY" }]);
  await expect.poll(() => screen(page)).toContain("受信箱");
});

test("one tap only readies 許可, and moving away or a double tap takes it back", async ({ page }) => {
  const answers = await holdApprovals(page, [asksToMerge]);
  await wear(page);
  // One of no conversation waits in the inbox all the same.
  await expect.poll(() => bright(page)).toContain("e2e PR をマージする");
  await act(page, "tap");
  await expect.poll(() => bright(page)).toContain("許可");
  await expect.poll(() => screen(page)).toContain("e2e 全部通っている");
  await act(page, "tap");
  await expect.poll(() => bright(page)).toContain("もう一度タップ");
  await act(page, "down");
  await expect.poll(() => bright(page)).not.toContain("もう一度タップ");
  await act(page, "up");
  await act(page, "tap");
  await expect.poll(() => bright(page)).toContain("もう一度タップ");
  await act(page, "double");
  await expect.poll(() => bright(page)).not.toContain("もう一度タップ");
  expect(answers).toEqual([]);
  // Listening, even when stopped, takes it back too.
  await act(page, "tap");
  await expect.poll(() => bright(page)).toContain("もう一度タップ");
  await act(page, "long");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(true);
  await act(page, "double");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(false);
  await expect.poll(() => bright(page)).not.toContain("もう一度タップ");
  expect(answers).toEqual([]);
  await act(page, "tap");
  await act(page, "tap");
  await expect.poll(() => answers).toEqual([{ id: "901", answer: "APPROVAL_ANSWER_ALLOW" }]);
});

test("今後は常に許可 is offered only where it can hold", async ({ page }) => {
  await holdApprovals(page, [
    { ...asksToMerge, id: "911", deed: "e2e 一度きり", once: true },
    { ...asksToMerge, id: "912", deed: "e2e まだ聞く", stillAsked: "e2e この操作は毎回聞く" },
    { ...asksToMerge, id: "913", deed: "e2e 定義を変える", tool: "definitions.change_definition", input: '{"definition":"e2e","toml":"","why":"","before":""}' },
    { ...asksToMerge, id: "914", deed: "e2e いつでも" },
  ]);
  await wear(page);
  const offered = async (deed: string) => {
    await pick(page, deed);
    await act(page, "tap");
    await expect.poll(() => screen(page)).toMatch(/却下|断る/);
    // Every page of the text, read by going on past the last answer.
    let shown = await screen(page);
    for (let i = 0; i < 6; i++) {
      await act(page, "down");
      shown += await screen(page);
    }
    await act(page, "double");
    await expect.poll(() => screen(page)).toContain("受信箱");
    return shown;
  };
  expect(await offered("e2e 一度きり")).not.toContain("今後は常に許可");
  const still = await offered("e2e まだ聞く");
  expect(still).not.toContain("今後は常に許可");
  expect(still).toContain("e2e この操作は毎回聞く");
  expect(await offered("e2e 定義を変える")).not.toContain("今後は常に許可");
  expect(await offered("e2e いつでも")).toContain("今後は常に許可");
});

test("a question is left unanswered here, or answered with several choices", async ({ page }) => {
  const answers = await holdApprovals(page, [
    {
      ...asksToMerge,
      id: "921",
      deed: "e2e どれを使う",
      questions: [{ question: "e2e どれを使う？", several: true, choices: [{ label: "e2e 赤" }, { label: "e2e 青" }, { label: "e2e 緑" }] }],
    },
  ]);
  await wear(page);
  await act(page, "tap");
  await pick(page, "ここでは答えない");
  await act(page, "tap");
  await act(page, "tap");
  await expect.poll(() => answers).toEqual([{ id: "921", answer: "APPROVAL_ANSWER_DENY" }]);

  await expect.poll(() => screen(page)).toContain("受信箱");
  await act(page, "tap");
  await pick(page, "これで答える");
  await act(page, "tap");
  await expect.poll(() => screen(page)).toContain("選んでから答える");
  await pick(page, "e2e 赤");
  await act(page, "tap");
  await pick(page, "e2e 緑");
  await act(page, "tap");
  await expect.poll(() => screen(page)).toContain("■ e2e 緑");
  await pick(page, "これで答える");
  await act(page, "tap");
  await act(page, "tap");
  await expect.poll(() => answers.at(-1)).toEqual({ id: "921", answer: "APPROVAL_ANSWER_ALLOW", replies: ["e2e 赤, e2e 緑"] });
});

test("an approval that arrives while elsewhere is told on the top", async ({ page, request }) => {
  await wear(page);
  await pick(page, "メモ");
  await act(page, "tap");
  await call(request, "ConsoleService", "Send", { text: "e2e 眼鏡 e2e-asks 届く", workgroup: "all", newConversation: true });
  const pending = async () => (await call<Inbox>(request, "ConsoleService", "GetInbox")).approvals?.find((a) => a.status === "pending")?.id;
  await expect.poll(pending, { timeout: 20_000 }).toBeTruthy();
  await expect.poll(() => screen(page)).toContain("新しい確認");
  await act(page, "double");
  await expect.poll(() => screen(page)).not.toContain("新しい確認");
  await call(request, "ConsoleService", "AnswerApproval", { id: await pending(), answer: "APPROVAL_ANSWER_DENY" });
});

test("what was told unasked is in the inbox, and what is said there answers the notice shown", async ({ page, request }) => {
  test.setTimeout(90_000);
  await giveTheVoiceAModel(request);
  const told = await tellUnasked(request, "眼鏡", "e2e 眼鏡 荷物が届きました");
  await wear(page);
  await pick(page, "通知");
  await act(page, "tap");
  await expect.poll(() => screen(page)).toContain("e2e 眼鏡 荷物が届きました");
  expect(await screen(page)).not.toContain("e2e-work");

  voice.next = "e2e 眼鏡 受け取っておいて";
  await act(page, "long");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(true);
  await speak(page, 2500, 1600);
  await expect.poll(async () => (await messages(request)).find((m) => m.text === voice.next)?.conversation).toBe(told.conversation);
});

test("what is told after the glasses open shows in the inbox", async ({ page, request }) => {
  test.setTimeout(150_000);
  await wear(page);
  await expect.poll(() => screen(page)).toContain("受信箱");
  const row = async () => (await screen(page)).match(/通知.*/)?.[0] ?? "";
  const before = await row();
  await tellUnasked(request, "眼鏡 後から", "e2e 眼鏡 後から届いた知らせ");
  await expect.poll(row, { timeout: 20_000 }).not.toBe(before);
  // Read and left, the notices keep telling the inbox what comes after.
  await pick(page, "通知");
  await act(page, "tap");
  await expect.poll(() => screen(page)).toContain("後から届いた知らせ");
  await act(page, "double");
  await expect.poll(() => screen(page)).toContain("受信箱");
  const read = await row();
  await tellUnasked(request, "眼鏡 さらに後から", "e2e 眼鏡 さらに後から届いた知らせ");
  await expect.poll(row, { timeout: 20_000 }).not.toBe(read);
});

test("a yes spoken on the inbox answers no approval, as none is shown", async ({ page, request }) => {
  test.setTimeout(90_000);
  await giveTheVoiceAModel(request);
  await call(request, "ConsoleService", "Send", { text: "e2e 眼鏡 e2e-asks 受信箱で", workgroup: "all", newConversation: true });
  const pending = async () => (await call<Inbox>(request, "ConsoleService", "GetInbox")).approvals?.find((a) => a.status === "pending")?.id;
  await expect.poll(pending, { timeout: 20_000 }).toBeTruthy();
  const id = await pending();
  await wear(page);
  await expect.poll(() => screen(page)).toContain("受信箱");
  voice.next = "はい、受信箱から";
  await act(page, "long");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(true);
  await speak(page, 2500, 1600);
  await expect.poll(async () => (await messages(request)).some((m) => m.text === voice.next)).toBe(true);
  expect(await pending()).toBe(id);
  await call(request, "ConsoleService", "AnswerApproval", { id, answer: "APPROVAL_ANSWER_DENY" });
});

test("a yes spoken to one notice answers nothing that another one asked", async ({ page, request }) => {
  test.setTimeout(150_000);
  await giveTheVoiceAModel(request);
  const other = await tellUnasked(request, "眼鏡 別件", "e2e 眼鏡 別の知らせ");
  await tellUnasked(request, "e2e-asks 眼鏡", "e2e 眼鏡 実行してよいですか");
  const pending = async () => (await call<Inbox>(request, "ConsoleService", "GetInbox")).approvals?.find((a) => a.status === "pending")?.id;
  const id = await pending();
  expect(id).toBeTruthy();

  await wear(page);
  await pick(page, "通知");
  await act(page, "tap");
  await expect.poll(() => screen(page)).toContain("ls");
  await expect
    .poll(async () => {
      if ((await screen(page)).includes("別の知らせ")) return true;
      await act(page, "up");
      return false;
    })
    .toBe(true);

  voice.next = "はい、眼鏡の別件";
  await act(page, "long");
  await expect.poll(() => page.evaluate(() => window.fake.microphone)).toBe(true);
  await speak(page, 2500, 1600);
  await expect.poll(async () => (await messages(request)).find((m) => m.text === voice.next)?.conversation).toBe(other.conversation);
  expect(await pending()).toBe(id);
  await call(request, "ConsoleService", "AnswerApproval", { id, answer: "APPROVAL_ANSWER_DENY" });
});

test("notices unread beyond one page are read in before they are marked read, and older ones on going up", async ({ page }) => {
  const told = (id: number) => ({ id: String(id), at: "1700000000", who: "SPEAKER_AIDE", text: `e2e 知らせ${id}番`, notice: "wake" });
  const asked: string[] = [];
  await page.route(/\/ListConversations$/, (route) => route.fulfill({ json: { notices: { unread: 2, last: told(300) } } }));
  await page.route(/\/ListMessages$/, (route) => {
    const { before = "0" } = route.request().postDataJSON() as { before?: string };
    asked.push(`list ${before}`);
    const at = before === "0" ? 300 : Number(before) - 100;
    return route.fulfill({ json: { messages: [told(at)], more: at > 100, readTo: "199" } });
  });
  await page.route(/\/ReadConversation$/, (route) => {
    asked.push(`read ${(route.request().postDataJSON() as { message?: string }).message}`);
    return route.fulfill({ json: {} });
  });
  await wear(page);
  await pick(page, "通知");
  await act(page, "tap");
  await expect.poll(() => asked).toContain("read 300");
  expect(asked.slice(0, asked.indexOf("read 300") + 1)).toEqual(["list 0", "list 300", "read 300"]);

  await expect.poll(() => bright(page)).toContain("知らせ300番");
  await act(page, "up");
  await expect.poll(() => bright(page)).toContain("知らせ200番");
  await act(page, "up");
  await expect.poll(() => bright(page)).toContain("知らせ100番");
});

test("the notice being read stays on screen when older pages are put before it", async ({ page, request }) => {
  const told = (id: number) => ({ id: String(id), at: "1700000000", who: "SPEAKER_AIDE", text: `e2e 知らせ${id}番`, notice: "wake" });
  // A newer notice moves where the pages of them break, so reading back reaches further than before.
  let came = false;
  const asked: string[] = [];
  await page.route(/\/ListConversations$/, (route) => route.fulfill({ json: { notices: { unread: 0, last: told(300) } } }));
  await page.route(/\/ListMessages$/, (route) => {
    const { before = "0" } = route.request().postDataJSON() as { before?: string };
    asked.push(`${came ? "then" : "first"} ${before}`);
    const [ids, more] = !came ? (before === "0" ? [[300], true] : [[200], true]) : before === "0" ? [[300, 400], true] : [[100, 200], false];
    return route.fulfill({ json: { messages: (ids as number[]).map(told), more, readTo: came ? "300" : "199" } });
  });
  await page.route(/\/ReadConversation$/, (route) => route.fulfill({ json: {} }));
  await wear(page);
  await pick(page, "通知");
  await act(page, "tap");
  await expect.poll(() => bright(page)).toContain("知らせ300番");
  await act(page, "up");
  await expect.poll(() => bright(page)).toContain("知らせ200番");

  came = true;
  await tellUnasked(request, "眼鏡の読み位置", "e2e 眼鏡 新しい知らせ");
  await expect.poll(() => asked).toContain("then 300");
  await page.evaluate(() => new Promise((drawn) => requestAnimationFrame(() => requestAnimationFrame(drawn))));
  expect(await bright(page)).toContain("知らせ200番");
  await act(page, "up");
  await expect.poll(() => bright(page)).toContain("知らせ100番");
});
