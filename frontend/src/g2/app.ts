/**
 * The secretary on the Even G2: an inbox the glasses open on, with what waits
 * for an answer first, the notices next and then the conversations, today,
 * tasks and memos; and talking by voice.
 *
 * The same input does the same everywhere: a tap opens or decides, a double tap
 * goes back and on the inbox asks whether to leave, a swipe moves or turns the
 * page, and only a long press listens. While listening, a tap sends and a
 * double tap stops without sending. A tap that would answer an approval only
 * readies the answer; a second tap on it sends it, so a stray tap gives nothing.
 */

import { ApprovalAnswer, type Approval, type ApprovalGiven, type ConsoleEvent, type ConsoleMessage, type Conversation, type ConversationNotices, Speaker } from "~/gen/famulen/v1/console_pb";
import type { CalendarEvent } from "~/gen/famulen/v1/calendar_pb";
import type { Record as Rec } from "~/gen/famulen/v1/records_pb";
import { api } from "~/lib/api";
import { addDays, clock, dayIn, hm, localDate, WEEKDAYS, weekdayIndex } from "~/lib/dates";
import { excerptOf, isOver, OWNER, plainText, SECRETARY, valueOf, WORKER } from "~/lib/records";
import type { Glasses, Input } from "./even";
import { type Level, type Page, Painter } from "./page";
import {
  type Draw,
  dots,
  draw,
  HELD_WIDTH,
  heldLines,
  heldScreen,
  type Line,
  listenScreen,
  listScreen,
  ROW_WIDTH,
  type Row,
  TALK_LINES,
  TALK_WIDTH,
  type Top,
  talkScreen,
} from "./screens";
import { clip, EM, linesIn, measure, pad, wrap } from "./text";
import { Listening, NOTHING_MS, RATE } from "./voice";

const ALL = "all";
/** What was told unasked is read as one conversation under this id. */
const NOTICES = 0n;
/** How long the dots wait for the secretary when nothing tells how long it works, as the console waits. */
const THINKING_SECONDS = 30 * 60;
/** Where what the owner says on the glasses tells the secretary it was said. */
const VIEW = "Even G2";

/** Where in the talk the owner is: pages are put before and after it as what is held changes. */
type Place = { id: bigint; within: number };

type Confirm = {
  name: "confirm";
  id: bigint;
  selected: number;
  page: number;
  /** The replies given to the questions before the one asked now. */
  replies: string[];
  /** The choices marked on a question that takes several. */
  marked: number[];
  /** The answer one tap readied; a second tap on it sends it. */
  armed: number | undefined;
};

type Screen =
  | { name: "inbox"; selected: number }
  | { name: "talk"; place: Place | undefined }
  | { name: "talks"; selected: number }
  | { name: "today"; selected: number }
  | { name: "tasks"; selected: number }
  | { name: "task"; id: string; selected: number }
  | Confirm
  | { name: "memos"; selected: number }
  | { name: "memo"; id: string; page: number }
  | { name: "listen"; about?: string; replyTo?: bigint; heard: string; back: Screen };

/** What a row of the inbox opens. */
type InboxItem = { approval: Approval } | { open: "notices" } | { open: "talks" | "today" | "tasks" | "memos"; label: string };

/** What a choice on an approval does when it is tapped. */
type Choice = { label: string; does: { answer: ApprovalAnswer } | { reply: string } | { mark: number } | "replies" };

type Data = {
  aide: string;
  tz: string;
  workgroup: string;
  talks: Conversation[];
  notices: ConversationNotices | undefined;
  messages: ConsoleMessage[];
  approvals: Approval[];
  events: CalendarEvent[];
  tasks: Rec[];
  memos: Rec[];
};

const ENTRIES = [
  { open: "talks", label: "会話" },
  { open: "today", label: "今日の予定" },
  { open: "tasks", label: "タスク" },
  { open: "memos", label: "メモ" },
] as const;

/** How the gateway names a held change to a service definition. */
const CHANGE_DEFINITION = "definitions.change_definition";
/** What sends the marked choices of a question that takes several. */
const REPLY = "これで答える";
/** What leaves a question unanswered here, as the console's button says. */
const NOT_HERE = "ここでは答えない";

/**
 * Words that answer the one approval on screen when they are all that is said,
 * or all that is said before a pause, as in 「送って、あと…」. Words that only
 * begin a sentence, such as お願い in お願いがある, answer nothing.
 */
const YES = /^(はい|うん|ええ|お願いします|おねがいします|お願い|送って|送ってください|いいよ|いいです|オーケー|オッケー|ok|許可|許可する)(?:[、。,.!！？?\s]|$)/i;
/** Words after a yes that take it back. */
const TAKEN_BACK = /やめ|止め|だめ|ダメ|待って|まって|違う|ちがう|キャンセル|いや|送らない|しないで/;
const NO = /^(いいえ|やめて|やめる|やめておいて|だめ|ダメ|送らないで|キャンセル|中止)(?:[、。,.!！？?\s]|$)/;

/** What a spoken answer to an approval means, if it is one. */
export function spokenAnswer(text: string): ApprovalAnswer | undefined {
  const said = text.trim();
  if (NO.test(said)) return ApprovalAnswer.DENY;
  // 「はい、やっぱりやめて」 takes the yes back; what is unsure is left to the secretary.
  if (YES.test(said) && !TAKEN_BACK.test(said.replace(YES, ""))) return ApprovalAnswer.ALLOW;
  return undefined;
}

/** What a call failed with, in words for the glasses. */
function why(e: unknown): string {
  const text = e instanceof Error ? e.message : String(e);
  if (/no model is assigned to 声の聞き取り/.test(text)) return "声の聞き取りのモデルが選ばれていない。設定で選ぶ";
  if (/声の聞き取り reached today's cap/.test(text)) return "声の聞き取りが今日の上限に達した";
  return clip(text.replace(/^\[\w+\]\s*/, ""), 900);
}

/** An approval's whole text, as the owner must read all of it before answering. */
export function approvalText(a: Approval): string {
  const rows = (given: ApprovalGiven[], depth: number): string[] =>
    given.flatMap((g) => {
      const name = g.name ? `${g.name}：` : "";
      if (g.rows.length) return [`${"  ".repeat(depth)}${g.name}`, ...rows(g.rows, depth + 1)];
      const indent = "  ".repeat(depth);
      return g.text.includes("\n") || measure(g.text) > 20 * EM ? [`${indent}${name}`, ...g.text.split("\n").map((l) => `${indent}${l}`)] : [`${indent}${name}${g.text}`];
    });
  const body = a.given.length ? rows(a.given, 0) : [a.input];
  return [a.summary, ...body].filter((t) => t.trim()).join("\n");
}

export class G2 {
  #glasses: Glasses;
  #painter: Painter;
  #draw: Draw;
  #screen: Screen = { name: "inbox", selected: 0 };
  /** The approvals the inbox has shown; those it has not are told on top elsewhere. */
  #seen = new Set<bigint>();
  #data: Data = { aide: "秘書", tz: "Asia/Tokyo", workgroup: "すべて", talks: [], notices: undefined, messages: [], approvals: [], events: [], tasks: [], memos: [] };
  #talk: bigint | undefined;
  /** Whose messages are held, and whether notices remain before the oldest of them. */
  #held: bigint | undefined;
  #more = false;
  /** The next thing said begins a conversation. */
  #fresh = false;
  #thinking = false;
  #notice = "";
  #step = 0;
  #listening: Listening | undefined;
  #hearing = false;
  #stop = new AbortController();
  #timers: ReturnType<typeof setInterval>[] = [];
  /** A hearing of what is said so far is under way. */
  #interim = false;
  /** What was said is being heard and sent. */
  #sending = false;
  /** What the owner said from here waits for the secretary's answer. */
  #awaiting = false;
  #thinkingUntil: ReturnType<typeof setTimeout> | undefined;
  #loads = 0;
  /** Gives up listening when the microphone sends nothing. */
  #silentUntil: ReturnType<typeof setTimeout> | undefined;
  /** Told of what happened, for the phone's screen. */
  onState: (state: string) => void = () => {};

  constructor(glasses: Glasses, art: Draw = draw) {
    this.#glasses = glasses;
    this.#painter = new Painter(glasses);
    this.#draw = art;
  }

  async start() {
    this.#glasses.onInput((input) => void this.#on(input).catch((e) => this.#fail(e)));
    // Set before anything is awaited, so that stopping while loading stops them too.
    this.#timers.push(setInterval(() => {
      if (this.#hearing || this.#thinking) {
        this.#step++;
        void this.#paint();
      }
    }, 400));
    this.#timers.push(setInterval(() => void this.#paint(), 30_000));
    await this.#load();
    if (this.#stop.signal.aborted) return;
    await this.#paint();
    void this.#follow();
  }

  #fail(e: unknown) {
    this.#notice = why(e);
    this.onState(this.#notice);
    void this.#paint();
  }

  /** Show or stop the dots of the secretary thinking, for at most `seconds`. */
  #think(on: boolean, seconds: number) {
    clearTimeout(this.#thinkingUntil);
    this.#thinking = on;
    if (!on) this.#awaiting = false;
    else
      this.#thinkingUntil = setTimeout(() => {
        this.#think(false, 0);
        void this.#paint();
      }, seconds * 1000);
  }

  async #load() {
    // Loads overlap; only the one begun last is kept.
    const asked = ++this.#loads;
    const talk = this.#talk;
    const [persona, workgroups, talks, inbox] = await Promise.all([
      api.settings.getPersona({}),
      api.workgroups.listWorkgroups({}),
      api.console.listConversations({ workgroup: ALL, limit: 12, also: this.#talk ?? NOTICES }),
      api.console.getInbox({}),
    ]);
    const tz = persona.timezone || "Asia/Tokyo";
    const day = dayIn(Math.floor(Date.now() / 1000), tz);
    const [events, tasks, memos] = await Promise.all([
      api.calendar.listEvents({ from: day, to: addDays(day, 1), workgroup: ALL }),
      api.records.listRecords({ kind: "tasks", workgroup: ALL }),
      api.records.listRecords({ kind: "memos", workgroup: ALL }),
    ]);
    if (asked !== this.#loads) return;
    this.#data = {
      aide: persona.name || "秘書",
      tz,
      workgroup: workgroups.workgroups.find((w) => w.id === ALL)?.name ?? "すべて",
      talks: talks.conversations,
      notices: talks.notices,
      messages: this.#data.messages,
      approvals: inbox.approvals.filter((a) => a.status === "pending"),
      events: events.events.filter((e) => !e.allDay || localDate(e.start) <= day),
      tasks: tasks.records,
      memos: memos.records.sort((a, b) => b.updated.localeCompare(a.updated)),
    };
    // What was opened meanwhile has read its messages on opening.
    if (this.#talk === talk) await this.#loadMessages();
  }

  async #loadTalks() {
    const asked = this.#loads;
    const talks = await api.console.listConversations({ workgroup: ALL, limit: 12, also: this.#talk ?? NOTICES });
    // A whole load begun meanwhile has read them as well, with the rest.
    if (asked !== this.#loads) return;
    this.#data.talks = talks.conversations;
    this.#data.notices = talks.notices;
  }

  async #loadMessages() {
    const talk = this.#talk;
    if (talk === undefined) {
      this.#data.messages = [];
      this.#held = undefined;
      return;
    }
    const notices = talk === NOTICES;
    const got = await api.console.listMessages(notices ? { workgroup: ALL, notices } : { workgroup: ALL, conversation: talk });
    let { messages, more } = got;
    // All that is unread is read in before any of it is marked read, and what was gone back to stays.
    const short = () => {
      const first = messages[0];
      const held = this.#held === talk ? this.#data.messages[0]?.id : undefined;
      return notices && more && !!first && (first.id > got.readTo + 1n || (held !== undefined && first.id > held));
    };
    while (this.#talk === talk && short()) {
      const page = await api.console.listMessages({ workgroup: ALL, notices, before: messages[0].id });
      messages = [...page.messages, ...messages];
      more = page.more;
    }
    // The owner may have opened another conversation meanwhile.
    if (this.#talk !== talk) return;
    this.#data.messages = messages;
    this.#held = talk;
    this.#more = notices && more;
    // A conversation on screen is read, as the console marks one it opens; the inbox only counts what is unread.
    const last = messages.at(-1);
    if (last && last.id > got.readTo && this.#screen.name === "talk") await api.console.readConversation({ conversation: talk, message: last.id, workgroup: ALL }).catch(() => undefined);
  }

  async #older() {
    const first = this.#data.messages[0];
    if (!first) return;
    const page = await api.console.listMessages({ workgroup: ALL, notices: true, before: first.id });
    if (this.#held !== NOTICES || this.#data.messages[0]?.id !== first.id) return;
    this.#data.messages = [...page.messages, ...this.#data.messages];
    this.#more = page.more;
  }

  /** Keep up with what the secretary says and what changes, until the page goes. */
  async #follow() {
    for (;;) {
      try {
        const events = api.console.subscribeEvents({ workgroup: ALL }, { signal: this.#stop.signal });
        // What changed while no stream was open is read once it is.
        await this.#load()
          .then(() => this.#paint())
          .catch((error) => this.#fail(error));
        for await (const e of events) {
          // A refresh that fails is told; only the stream breaking makes it be followed anew.
          await this.#take(e.event).catch((error) => this.#fail(error));
        }
      } catch {
        if (this.#stop.signal.aborted) return;
      }
      await new Promise((r) => setTimeout(r, 2_000));
    }
  }

  /** What one change told by the console means for the glasses. */
  async #take(event: ConsoleEvent["event"]) {
    if (event.case === "message") {
      const m = event.value;
      const here = this.#talk === NOTICES ? m.notice !== "" : m.conversation === this.#talk;
      if (m.who === Speaker.AIDE && here) this.#think(false, 0);
      // Whatever is open, a message changes what the inbox and the list of conversations tell.
      await Promise.all([here ? this.#loadMessages() : undefined, this.#loadTalks()]);
    } else if (event.case === "working") {
      // Only what was said from here is waited on; the console tells how long it lasts unless told again.
      if (this.#awaiting) this.#think(event.value.text !== "", event.value.seconds);
    } else {
      await this.#load();
    }
    await this.#paint();
  }


  stop() {
    this.#stop.abort();
    for (const timer of this.#timers) clearInterval(timer);
    this.#timers = [];
    clearTimeout(this.#thinkingUntil);
    if (this.#listening) void this.#close();
  }

  #top(): Top {
    const now = Math.floor(Date.now() / 1000);
    const day = dayIn(now, this.#data.tz);
    const [, m, d] = day.split("-").map(Number);
    const s = this.#screen.name;
    const unseen = s === "inbox" || s === "confirm" || s === "listen" ? 0 : this.#data.approvals.filter((a) => !this.#seen.has(a.id)).length;
    // The conversation has room to say it under the last exchange; elsewhere only the top has.
    const told = s === "talk" ? "" : this.#notice;
    return {
      clock: `${clock(now, this.#data.tz)}  ${m}/${d} ${WEEKDAYS[weekdayIndex(day)]}`,
      workgroup: this.#data.workgroup,
      confirms: this.#data.approvals.length,
      tasks: this.#ownTasks().length,
      banner: told || (unseen ? `新しい確認 ${unseen} · 受信箱で答える` : undefined),
    };
  }

  #openTasks(): Rec[] {
    return this.#data.tasks.filter((t) => !isOver(t));
  }

  #ownTasks(): Rec[] {
    return this.#openTasks().filter((t) => [OWNER, ""].includes(valueOf(t, "Assignee")));
  }

  /** Tasks in the order shown: the owner's, then the secretary's, then what was done today. */
  #taskList(): Rec[] {
    const day = dayIn(Math.floor(Date.now() / 1000), this.#data.tz);
    const due = (t: Rec) => valueOf(t, "Due") || "9999";
    const mine = this.#ownTasks().sort((a, b) => due(a).localeCompare(due(b)));
    const others = this.#openTasks()
      .filter((t) => !mine.includes(t))
      .sort((a, b) => due(a).localeCompare(due(b)));
    const done = this.#data.tasks.filter((t) => isOver(t) && valueOf(t, "Finished").slice(0, 10) === day);
    return [...mine, ...others, ...done];
  }

  #taskRow(t: Rec): Row {
    const assignee = valueOf(t, "Assignee");
    const status = valueOf(t, "Status");
    const due = valueOf(t, "Due");
    const day = dayIn(Math.floor(Date.now() / 1000), this.#data.tz);
    const when = !due ? "" : due.slice(0, 10) === day ? hm(due) || "今日" : `${Number(due.slice(5, 7))}/${Number(due.slice(8, 10))}`;
    const who = assignee === SECRETARY ? this.#data.aide : assignee === WORKER ? "手代" : "";
    const note = [who, who ? statusWord(status) : when].filter(Boolean).join(" · ");
    const mark = isOver(t) ? "☑" : "□";
    return { text: `${pad(`${mark} ${clip(plainText(t.title), ROW_WIDTH - 190)}`, ROW_WIDTH - 170)}${note}`, level: isOver(t) ? 1 : 2 };
  }

  #nextEvent(): CalendarEvent | undefined {
    const now = Date.now();
    return this.#data.events.find((e) => !e.allDay && Date.parse(e.end) > now);
  }

  #untilText(e: CalendarEvent): string {
    const left = Math.ceil((Date.parse(e.start) - Date.now()) / 60_000);
    if (left <= 0) return "いま";
    return `あと ${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
  }

  #eventTitle(e: CalendarEvent): string {
    return e.title || "予定あり";
  }

  /**
   * The conversation, broken into the pages the glasses show, oldest first, where
   * the newest exchange begins, and the message each page's exchange begins with.
   */
  /** The page of the talk on screen; the newest one unless the owner went elsewhere. */
  #at(place: Place | undefined, { of, newest }: { of: (ConsoleMessage | undefined)[]; newest: number }): number {
    const first = place ? of.findIndex((m) => m?.id === place.id) : -1;
    if (!place || first < 0) return newest;
    return Math.min(first + place.within, of.findLastIndex((m) => m?.id === place.id));
  }

  #placeOf(at: number, { of }: { of: (ConsoleMessage | undefined)[] }): Place | undefined {
    const id = of[at]?.id;
    return id === undefined ? undefined : { id, within: at - of.findIndex((m) => m?.id === id) };
  }

  #talkPages(): {

 all: Line[][]; newest: number; of: (ConsoleMessage | undefined)[] } {
    const exchanges: Line[][] = [];
    const first: ConsoleMessage[] = [];
    for (const m of this.#data.messages) {
      const level: Level = m.who === Speaker.OWNER ? 2 : 4;
      const lines = wrap(plainText(m.text), TALK_WIDTH).map((text) => ({ text, level }));
      if (m.who === Speaker.OWNER || this.#talk === NOTICES || exchanges.length === 0) {
        exchanges.push(lines);
        first.push(m);
      } else exchanges[exchanges.length - 1].push({ text: "", level: 1 }, ...lines);
    }
    if (exchanges.length === 0) exchanges.push([]);
    const last = exchanges[exchanges.length - 1];
    const next = this.#nextEvent();
    if (next) last.unshift({ text: clip(`次 ${hm(next.start)} ${this.#eventTitle(next)}（${this.#untilText(next)}）`, TALK_WIDTH), level: 2 });
    for (const a of this.#shownApprovals()) {
      // On the notices, each is under what asked for it.
      const under = this.#talk === NOTICES ? exchanges[first.findLastIndex((m) => m.conversation === a.conversation)] : last;
      under.push({ text: "", level: 1 }, ...wrap(approvalText(a), TALK_WIDTH).map((text) => ({ text, level: 3 as Level })));
    }
    if (this.#thinking) last.push({ text: dots(this.#step), level: 4 });
    if (this.#notice) last.push({ text: "", level: 1 }, ...wrap(this.#notice, TALK_WIDTH).map((text) => ({ text, level: 2 as Level })));
    const paged = exchanges.map((lines) => pages(lines, TALK_LINES));
    const all = paged.flat();
    return { all, newest: all.length - paged[paged.length - 1].length, of: paged.flatMap((p, i) => p.map(() => first[i])) };
  }

  /** Approvals asked in the conversation on screen. */
  #shownApprovals(): Approval[] {
    const told = this.#talk === NOTICES ? new Set(this.#data.messages.map((m) => m.conversation)) : new Set([this.#talk]);
    return this.#data.approvals.filter((a) => a.conversation !== 0n && told.has(a.conversation));
  }

  #page(): Page {
    const s = this.#screen;
    const top = this.#top();
    const art = this.#draw;
    switch (s.name) {
      case "inbox": {
        for (const a of this.#data.approvals) this.#seen.add(a.id);
        const items = this.#inbox();
        const rows = items.map((item) => this.#inboxRow(item));
        const waiting = this.#data.approvals.length;
        return listScreen(top, { icon: "confirm", title: "受信箱", note: `${waiting ? `確認 ${waiting} · ` : ""}長押しで話す` }, rows, Math.min(s.selected, rows.length - 1), [], art);
      }
      case "talk": {
        const pages = this.#talkPages();
        const { all } = pages;
        const at = this.#at(s.place, pages);
        return talkScreen(top, { lines: all[at], at, of: all.length }, art);
      }
      case "talks": {
        const rows: Row[] = [{ text: "新しい話", level: 2 }, ...this.#noticeRows(), ...this.#data.talks.map((c) => this.#talkRow(c))];
        return listScreen(top, { icon: "talk", title: "会話", note: `${this.#data.talks.length} 件` }, rows, s.selected, [], art);
      }
      case "today": {
        const day = dayIn(Math.floor(Date.now() / 1000), this.#data.tz);
        const [, m, d] = day.split("-").map(Number);
        const next = this.#nextEvent();
        const rows = this.#data.events.map((e) => ({
          text: `${e.allDay ? "終日" : hm(e.start)}  ${clip(this.#eventTitle(e), ROW_WIDTH - 180)}${e === next ? `   ${this.#untilText(e)}` : ""}`,
          level: (next && this.#data.events.indexOf(e) < this.#data.events.indexOf(next) ? 1 : 2) as Level,
        }));
        return listScreen(top, { icon: "calendar", title: "今日の予定", note: `${m}/${d} ${WEEKDAYS[weekdayIndex(day)]} · ${rows.length} 件` }, rows, s.selected, [], art);
      }
      case "tasks": {
        const own = this.#ownTasks().length;
        const aide = this.#openTasks().length - own;
        return listScreen(top, { icon: "tasks", title: "タスク", note: `あなた ${own} · ${this.#data.aide} ${aide}` }, this.#taskList().map((t) => this.#taskRow(t)), s.selected, [], art);
      }
      case "task": {
        const t = this.#data.tasks.find((r) => r.id === s.id);
        if (!t) return this.#back();
        const due = valueOf(t, "Due");
        const note = [due ? `${Number(due.slice(5, 7))}/${Number(due.slice(8, 10))} ${hm(due)}`.trim() : "", valueOf(t, "Assignee") === SECRETARY ? `${this.#data.aide}の分` : "あなたの分"]
          .filter(Boolean)
          .join(" · ");
        return heldScreen(top, { icon: "tasks", title: clip(plainText(t.title), 300), note, body: [], at: 0, of: 1 }, this.#taskChoices(t), s.selected, art);
      }
      case "confirm": {
        const a = this.#data.approvals.find((x) => x.id === s.id);
        if (!a) return this.#back();
        const choices = this.#confirmChoices(a, s);
        const body = this.#confirmPages(a, s, choices.length);
        const page = Math.min(s.page, body.length - 1);
        const labels = choices.map((c, i) => (i === s.armed ? `${c.label} · もう一度タップで決める` : c.label));
        return heldScreen(
          top,
          { icon: "confirm", title: clip(a.deed || a.tool, 300), note: [a.place, clock(a.createdAt, this.#data.tz)].filter(Boolean).join(" · "), body: body[page], at: page, of: body.length },
          labels,
          s.selected,
          art,
        );
      }
      case "memos": {
        const memos = this.#data.memos;
        const rows = memos.map((r) => ({ text: `${pad(clip(plainText(r.title), ROW_WIDTH - 180), ROW_WIDTH - 170)}${shortDay(r.updated, this.#data.tz)}`, level: 2 as Level }));
        const chosen = memos[s.selected];
        const below = chosen ? wrap(excerptOf(chosen.notes, 80), ROW_WIDTH).slice(0, 2).map((text) => ({ text, level: 3 as Level })) : [];
        return listScreen(top, { icon: "memos", title: "メモ", note: `${memos.length} 件` }, rows, s.selected, below, art);
      }
      case "memo": {
        const r = this.#data.memos.find((x) => x.id === s.id);
        if (!r) return this.#back();
        const all = memoPages(r);
        const at = Math.min(s.page, all.length - 1);
        return talkScreen(top, { lines: all[at], at, of: all.length }, art);
      }
      case "listen": {
        const { all, newest } = this.#talkPages();
        const shown = all[newest] ?? [];
        return listenScreen(top, shown, s.about, `${s.heard}${dots(this.#step)}`, art);
      }
    }
  }

  /** Where a screen whose item is gone goes instead. */
  #back(): Page {
    this.#screen = { name: "inbox", selected: 0 };
    return this.#page();
  }

  /** The inbox in the order shown: every approval that waits, whatever asked it, then the notices, then the rest. */
  #inbox(): InboxItem[] {
    const notices: InboxItem[] = this.#data.notices?.last ? [{ open: "notices" }] : [];
    return [...this.#data.approvals.map((approval) => ({ approval })), ...notices, ...ENTRIES];
  }

  #inboxRow(item: InboxItem): Row {
    if ("approval" in item) {
      const a = item.approval;
      return { text: `${pad(`確認  ${clip(a.deed || a.tool, ROW_WIDTH - 150)}`, ROW_WIDTH - 90)}${clock(a.createdAt, this.#data.tz)}`, level: 3 };
    }
    if (item.open === "notices") {
      const unread = this.#data.notices?.unread ?? 0;
      return { text: `通知${unread ? `  未読 ${unread}` : ""}`, level: unread ? 3 : 2 };
    }
    const count = item.open === "tasks" ? this.#ownTasks().length : item.open === "today" ? this.#data.events.length : 0;
    return { text: `${item.label}${count ? `  ${count}` : ""}`, level: 2 };
  }

  #noticeRows(): Row[] {
    const told = this.#data.notices;
    if (!told?.last) return [];
    const unread = told.unread ? `  ${told.unread}` : "";
    return [{ text: `通知${unread}`, level: this.#talk === NOTICES ? 3 : 2 }];
  }

  /** What the conversation list offers below 新しい話, in the order shown. */
  #choices(): bigint[] {
    return [...this.#noticeRows().map(() => NOTICES), ...this.#data.talks.map((c) => c.id)];
  }

  #talkRow(c: Conversation): Row {
    const unread = c.unread ? `  ${c.unread}` : "";
    return { text: `${clip(c.title || "（題なし）", ROW_WIDTH - 60)}${unread}`, level: c.id === this.#talk ? 3 : 2 };
  }

  /** What can be done with a task; one a worker runs is not handed to anyone else from here. Talking about it is a long press. */
  #taskActions(t: Rec): { label: string; act: "finish" | "hand" }[] {
    const who = valueOf(t, "Assignee");
    const hand = who === WORKER ? [] : [{ label: who === SECRETARY ? "自分でやる" : `${this.#data.aide}に任せる`, act: "hand" as const }];
    return [{ label: isOver(t) ? "まだに戻す" : "済にする", act: "finish" }, ...hand];
  }

  #taskChoices(t: Rec): string[] {
    return this.#taskActions(t).map((a) => a.label);
  }

  /** The whole of what is asked, with the question asked now, a page at a time above `choices` answers. */
  #confirmPages(a: Approval, s: Confirm, choices: number): string[][] {
    const q = a.questions[s.replies.length];
    const text = [approvalText(a), a.stillAsked, q?.question ?? ""].filter((t) => t.trim()).join("\n");
    const lines = wrap(text, HELD_WIDTH);
    const room = heldLines(choices);
    const all: string[][] = [];
    for (let i = 0; i < lines.length; i += room) all.push(lines.slice(i, i + room));
    return all.length ? all : [[]];
  }

  /**
   * The answers an approval takes, as the console offers them: allow and deny, and
   * 今後は常に許可 only where it would hold; or the question's choices, one question
   * at a time, and leaving it unanswered here.
   */
  #confirmChoices(a: Approval, s: Confirm): Choice[] {
    const q = a.questions[s.replies.length];
    const notHere: Choice = { label: NOT_HERE, does: { answer: ApprovalAnswer.DENY } };
    if (q?.several) {
      const marks = q.choices.map((c, i): Choice => ({ label: `${s.marked.includes(i) ? "■" : "□"} ${c.label}`, does: { mark: i } }));
      return [...marks, { label: REPLY, does: "replies" }, notHere];
    }
    if (q) return [...q.choices.map((c): Choice => ({ label: c.label, does: { reply: c.label } })), notHere];
    const change = a.tool === CHANGE_DEFINITION;
    const always: Choice[] = a.once || a.stillAsked || change ? [] : [{ label: "今後は常に許可", does: { answer: ApprovalAnswer.ALWAYS } }];
    return [
      { label: change ? "許す" : "許可", does: { answer: ApprovalAnswer.ALLOW } },
      { label: change ? "断る" : "却下", does: { answer: ApprovalAnswer.DENY } },
      ...always,
    ];
  }

  async #paint() {
    try {
      await this.#painter.show(this.#page());
    } catch (e) {
      this.onState(why(e));
    }
  }

  #count(): number {
    const s = this.#screen;
    switch (s.name) {
      case "inbox":
        return this.#inbox().length;
      case "talks":
        return this.#choices().length + 1;
      case "today":
        return this.#data.events.length;
      case "tasks":
        return this.#taskList().length;
      case "task": {
        const t = this.#data.tasks.find((r) => r.id === s.id);
        return t ? this.#taskChoices(t).length : 0;
      }
      case "confirm": {
        const a = this.#data.approvals.find((x) => x.id === s.id);
        return a ? this.#confirmChoices(a, s).length : 0;
      }
      case "memos":
        return this.#data.memos.length;
      default:
        return 0;
    }
  }

  async #on(input: Input) {
    if (input.kind === "sound") return this.#hear(input.pcm);
    if (this.#sending && input.kind !== "cleared" && input.kind !== "gone") return;
    if (input.kind === "cleared") {
      this.#painter.forget();
      return this.#paint();
    }
    if (input.kind === "stayed") return this.#paint();
    if (input.kind === "gone") return this.stop();
    if (input.kind !== "up" && input.kind !== "down") this.#notice = "";
    const s = this.#screen;
    if (s.name === "listen") {
      if (input.kind === "tap") return this.#finish();
      if (input.kind === "double") return this.#cancel();
      return;
    }
    if (input.kind === "long") return this.#speak();
    if (input.kind === "double") return this.#goBack();
    if (input.kind === "up" || input.kind === "down") return this.#move(input.kind === "up" ? -1 : 1);
    return this.#tap();
  }

  /** Listen about what is on screen: the notice shown, the approval, event, task or memo chosen. */
  #speak() {
    const s = this.#screen;
    switch (s.name) {
      case "talk": {
        const pages = this.#talkPages();
        // On the notices, what is said answers the one on screen.
        return this.#listen(undefined, this.#talk === NOTICES ? pages.of[this.#at(s.place, pages)]?.id : undefined);
      }
      case "today": {
        const e = this.#data.events[s.selected];
        return this.#listen(e ? `予定：${e.allDay ? "終日" : hm(e.start)} ${this.#eventTitle(e)}` : undefined);
      }
      case "tasks":
      case "task": {
        const t = s.name === "task" ? this.#data.tasks.find((r) => r.id === s.id) : this.#taskList()[s.selected];
        return this.#listen(t ? `タスク：${plainText(t.title)}` : undefined);
      }
      case "confirm": {
        const a = this.#data.approvals.find((x) => x.id === s.id);
        return this.#listen(a ? `確認：${a.deed || a.tool}` : undefined);
      }
      case "memos":
      case "memo": {
        const r = s.name === "memo" ? this.#data.memos.find((x) => x.id === s.id) : this.#data.memos[s.selected];
        return this.#listen(r ? `メモ：${plainText(r.title)}` : undefined);
      }
      default:
        return this.#listen(undefined);
    }
  }

  async #goBack() {
    const s = this.#screen;
    switch (s.name) {
      case "inbox":
        return this.#glasses.leave();
      case "task":
        this.#screen = { name: "tasks", selected: Math.max(0, this.#taskList().findIndex((t) => t.id === s.id)) };
        break;
      case "confirm":
        // A readied answer is taken back first; nothing is answered on the way out.
        this.#screen = s.armed !== undefined ? { ...s, armed: undefined } : this.#inboxAt({ approval: s.id });
        break;
      case "memo":
        this.#screen = { name: "memos", selected: Math.max(0, this.#data.memos.findIndex((m) => m.id === s.id)) };
        break;
      case "talk":
        this.#screen = this.#inboxAt(this.#talk === NOTICES ? "notices" : "talks");
        break;
      case "talks":
      case "today":
      case "tasks":
      case "memos":
        this.#screen = this.#inboxAt(s.name);
        break;
    }
    return this.#paint();
  }

  /** The inbox, on the row the owner came back from. */
  #inboxAt(from: { approval: bigint } | "notices" | "talks" | "today" | "tasks" | "memos"): Screen {
    const at = this.#inbox().findIndex((item) => (typeof from === "string" ? "open" in item && item.open === from : "approval" in item && item.approval.id === from.approval));
    return { name: "inbox", selected: Math.max(0, at) };
  }

  async #move(by: -1 | 1) {
    const s = this.#screen;
    if (s.name === "talk") {
      let pages = this.#talkPages();
      let at = this.#at(s.place, pages);
      // Going up past the oldest page held reads in what was told before it.
      if (by < 0 && at === 0 && this.#talk === NOTICES && this.#more) {
        const here = this.#placeOf(at, pages);
        await this.#older();
        if (this.#screen !== s) return;
        pages = this.#talkPages();
        at = this.#at(here, pages);
      }
      const next = Math.min(Math.max(0, at + by), pages.all.length - 1);
      this.#screen = { name: "talk", place: next === pages.newest ? undefined : this.#placeOf(next, pages) };
    } else if (s.name === "memo") {
      const r = this.#data.memos.find((x) => x.id === s.id);
      const last = r ? memoPages(r).length - 1 : 0;
      this.#screen = { ...s, page: Math.min(Math.max(0, s.page + by), last) };
    } else if (s.name === "confirm") {
      const a = this.#data.approvals.find((x) => x.id === s.id);
      const choices = a ? this.#confirmChoices(a, s).length : 0;
      const pagesOf = a ? this.#confirmPages(a, s, choices).length : 1;
      const last = choices - 1;
      // The whole text comes before the answers: past the ends, the text turns its pages.
      // Turning a page of the text puts the choice back on the first answer, so reading on never lands on 今後は常に許可.
      // Moving takes back a readied answer, so the second tap is on what the first one readied.
      const moved = { ...s, armed: undefined };
      if (by < 0 && s.selected === 0 && s.page > 0) this.#screen = { ...moved, page: s.page - 1, selected: 0 };
      else if (by > 0 && s.selected === last && s.page < pagesOf - 1) this.#screen = { ...moved, page: s.page + 1, selected: 0 };
      else this.#screen = { ...moved, selected: Math.min(Math.max(0, s.selected + by), Math.max(0, last)) };
    } else if ("selected" in s) {
      this.#screen = { ...s, selected: Math.min(Math.max(0, s.selected + by), Math.max(0, this.#count() - 1)) };
    }
    return this.#paint();
  }

  async #tap() {
    const s = this.#screen;
    switch (s.name) {
      case "inbox": {
        const item = this.#inbox()[Math.min(s.selected, this.#count() - 1)];
        if (!item) return;
        if ("approval" in item) {
          this.#screen = { name: "confirm", id: item.approval.id, selected: 0, page: 0, replies: [], marked: [], armed: undefined };
          return this.#paint();
        }
        if (item.open === "notices") return this.#open(NOTICES);
        const next = this.#nextEvent();
        // Today opens on what comes next; the rest open on their first item.
        this.#screen = { name: item.open, selected: item.open === "today" && next ? this.#data.events.indexOf(next) : 0 };
        return this.#paint();
      }
      case "talks": {
        if (s.selected === 0) {
          this.#fresh = true;
          return this.#open(undefined);
        }
        this.#fresh = false;
        return this.#open(this.#choices()[s.selected - 1]);
      }
      case "tasks": {
        const t = this.#taskList()[s.selected];
        if (!t) return;
        this.#screen = { name: "task", id: t.id, selected: 0 };
        return this.#paint();
      }
      case "task": {
        const t = this.#data.tasks.find((r) => r.id === s.id);
        if (!t) return;
        const act = this.#taskActions(t)[s.selected]?.act;
        if (!act) return;
        const [name, value] =
          act === "finish" ? ["Status", isOver(t) ? "pending" : "done"] : ["Assignee", valueOf(t, "Assignee") === SECRETARY ? OWNER : SECRETARY];
        await api.records.saveRecord({ kind: "tasks", id: t.id, fields: [{ name, value }] });
        await this.#load();
        this.#screen = { name: "tasks", selected: Math.max(0, this.#taskList().findIndex((r) => r.id === t.id)) };
        return this.#paint();
      }
      case "confirm":
        return this.#answer(s);
      case "memos": {
        const r = this.#data.memos[s.selected];
        if (!r) return;
        this.#screen = { name: "memo", id: r.id, page: 0 };
        return this.#paint();
      }
    }
  }

  /** Open a conversation, the notices, or none for the next thing said to begin one. */
  async #open(talk: bigint | undefined) {
    // What was waited on in the conversation left is not waited on here.
    this.#think(false, 0);
    this.#notice = "";
    this.#talk = talk;
    this.#screen = { name: "talk", place: undefined };
    await this.#loadMessages();
    return this.#paint();
  }

  async #answer(s: Confirm) {
    const a = this.#data.approvals.find((x) => x.id === s.id);
    if (!a) return;
    const choice = this.#confirmChoices(a, s)[s.selected];
    if (!choice) return;
    const { does } = choice;
    if (typeof does === "object" && "mark" in does) {
      const marked = s.marked.includes(does.mark) ? s.marked.filter((m) => m !== does.mark) : [...s.marked, does.mark].sort((x, y) => x - y);
      this.#screen = { ...s, marked, armed: undefined };
      return this.#paint();
    }
    const q = a.questions[s.replies.length];
    const reply = does === "replies" ? s.marked.map((m) => q?.choices[m]?.label ?? "").join(", ") : "reply" in does ? does.reply : undefined;
    if (does === "replies" && !reply) {
      this.#notice = "選んでから答える";
      return this.#paint();
    }
    // A reply to a question before the last only moves on to the next one.
    if (reply !== undefined && s.replies.length + 1 < a.questions.length) {
      this.#screen = { ...s, selected: 0, page: 0, replies: [...s.replies, reply], marked: [], armed: undefined };
      return this.#paint();
    }
    if (s.armed !== s.selected) {
      this.#screen = { ...s, armed: s.selected };
      return this.#paint();
    }
    if (reply !== undefined) await api.console.answerApproval({ id: a.id, answer: ApprovalAnswer.ALLOW, replies: [...s.replies, reply] });
    else if (typeof does === "object" && "answer" in does) await api.console.answerApproval({ id: a.id, answer: does.answer });
    await this.#load();
    this.#screen = { name: "inbox", selected: 0 };
    return this.#paint();
  }

  async #listen(about: string | undefined, replyTo?: bigint) {
    const was = this.#screen;
    // A readied answer is taken back, so the tap that ends listening cannot be what decides it.
    const back = was.name === "confirm" ? { ...was, armed: undefined } : was;
    this.#screen = { name: "listen", about, replyTo, heard: "", back };
    const listening = new Listening();
    this.#listening = listening;
    this.#hearing = true;
    await this.#paint();
    const open = await this.#glasses.microphone(true);
    // Sent or put away while the microphone was opening: it is not wanted now.
    if (this.#listening !== listening) {
      if (open) await this.#glasses.microphone(false);
      return;
    }
    if (open) {
      // The samples count the time; with none coming, the clock gives up instead.
      this.#silentUntil = setTimeout(() => {
        if (this.#listening === listening && listening.ms() === 0) void this.#cancel();
      }, NOTHING_MS);
    }
    if (!open) {
      // It may open after the page gave up waiting.
      await this.#glasses.microphone(false);
      this.#hearing = false;
      this.#listening = undefined;
      this.#screen = back;
      this.#fail(new Error("マイクを開けなかった"));
    }
  }

  async #hear(pcm: Uint8Array) {
    const listening = this.#listening;
    const s = this.#screen;
    if (!listening || s.name !== "listen") return;
    const heard = listening.take(pcm);
    if (heard === "nothing") return this.#cancel();
    if (heard === "done") return this.#finish();
    // One hearing of what was said so far at a time, so they neither pile up nor land out of order.
    if (!this.#interim && listening.due()) {
      this.#interim = true;
      const so = await api.console.transcribe({ pcm: listening.sound(), rate: RATE, preview: true }).catch(() => undefined);
      this.#interim = false;
      if (so && this.#listening === listening && this.#screen.name === "listen") {
        this.#screen = { ...this.#screen, heard: so.text };
        await this.#paint();
      }
    }
  }

  async #close(): Promise<Listening | undefined> {
    clearTimeout(this.#silentUntil);
    const listening = this.#listening;
    this.#listening = undefined;
    await this.#glasses.microphone(false);
    return listening;
  }

  async #cancel() {
    await this.#close();
    this.#hearing = false;
    const s = this.#screen;
    this.#screen = s.name === "listen" ? s.back : s;
    return this.#paint();
  }

  async #finish() {
    const s = this.#screen;
    if (s.name !== "listen" || this.#sending) return;
    // From here what was said goes; nothing the owner does stops it halfway.
    this.#sending = true;
    const listening = await this.#close();
    try {
      const text = listening?.spoke() ? (await api.console.transcribe({ pcm: listening.sound(), rate: RATE })).text.trim() : "";
      this.#hearing = false;
      if (!text) {
        this.#screen = s.back;
        return this.#paint();
      }
      this.#screen = { name: "talk", place: undefined };
      await this.#say(text, s.about, s.back, s.replyTo);
    } catch (e) {
      this.#hearing = false;
      this.#think(false, 0);
      this.#screen = s.back;
      this.#fail(e);
    } finally {
      this.#sending = false;
    }
  }

  async #say(text: string, about: string | undefined, from: Screen, replyTo = 0n) {
    // Said away from a conversation, it goes on in the one last open, or the newest, unless a new one was asked for.
    if (this.#talk === undefined && !this.#fresh) this.#talk = this.#data.talks[0]?.id;
    // On the notices, a spoken yes reaches only what the one replied to asked.
    const told = this.#data.messages.find((m) => m.id === replyTo)?.conversation;
    // Only an approval that was on screen while speaking can be answered by voice.
    const shown = from.name !== "talk" ? [] : this.#shownApprovals().filter((a) => this.#talk !== NOTICES || a.conversation === told);
    // An approval that asks questions is answered by choosing, from the inbox.
    const answer = !about && shown.length === 1 && shown[0].questions.length === 0 ? spokenAnswer(text) : undefined;
    // The words go to the secretary whether or not the answer could be given.
    if (answer !== undefined) await api.console.answerApproval({ id: shown[0].id, answer }).catch((e) => this.#fail(e));
    this.#awaiting = true;
    this.#think(true, THINKING_SECONDS);
    await this.#paint();
    const sent = await api.console.send({
      text,
      workgroup: ALL,
      view: from.name === "talk" ? VIEW : `${VIEW} · ${screenWord(from)}`,
      selection: about ?? "",
      replyTo,
      conversation: this.#talk ?? NOTICES,
      newConversation: !replyTo && !this.#talk,
      device: "g2",
    });
    this.#fresh = false;
    if (sent.conversation) this.#talk = sent.conversation;
    await this.#load();
    await this.#paint();
  }
}

/** The pages `lines` take in boxes of `room` lines, each marked with where it is when there are several. */
export function pages(lines: Line[], room: number): Line[][] {
  if (lines.length <= room) return [lines];
  const per = room - 1;
  const count = Math.ceil(lines.length / per);
  return Array.from({ length: count }, (_, i) => [...lines.slice(i * per, (i + 1) * per), { text: `(${i + 1}/${count})`, level: 1 as Level }]);
}

/** A memo's whole text, a page at a time. */
function memoPages(r: Rec): Line[][] {
  return pages([{ text: plainText(r.title), level: 4 }, ...wrap(plainText(r.notes), TALK_WIDTH).map((text) => ({ text, level: 3 as Level }))], TALK_LINES);
}

function statusWord(status: string): string {
  return { in_progress: "進めている", waiting: "返事待ち", pending: "これから" }[status] ?? "";
}

function screenWord(s: Screen): string {
  return { inbox: "受信箱", talk: "会話", talks: "会話", today: "今日の予定", tasks: "タスク", task: "タスク", confirm: "確認", memos: "メモ", memo: "メモ", listen: "会話" }[s.name];
}

function shortDay(at: string, tz: string): string {
  if (!at) return "";
  const day = at.slice(0, 10);
  const today = dayIn(Math.floor(Date.now() / 1000), tz);
  if (day === today) return "今日";
  if (day === addDays(today, -1)) return "昨日";
  return `${Number(day.slice(5, 7))}/${Number(day.slice(8, 10))}`;
}
