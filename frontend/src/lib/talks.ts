import { createAsync, query, revalidate } from "@solidjs/router";
import { createEffect, createMemo, createSignal, on, onCleanup, untrack } from "solid-js";
import { type Conversation, type ConversationNotices, ConversationSchema, type ConsoleMessage, ConsoleMessageSchema } from "~/gen/famulen/v1/console_pb";
import { api } from "./api";
import { merged } from "./conversation";
import { pushed, working } from "./events";
import { createSame } from "./kept";
import { keep, kept } from "./storage";

/** What the conversation column shows: every conversation, one, what was told unasked, the beginning of another conversation, or all that was said in one line. */
export type Place = { kind: "list" } | { kind: "new" } | { kind: "all" } | { kind: "notices" } | { kind: "talk"; id: bigint };

const KEY = "famulen.talk";

const [place, setPlace] = createSignal<Place>({ kind: "list" });
/** The conversation that was open last, to go on with. */
const [lastOpen, setLastOpen] = createSignal<bigint>();

export { lastOpen, place };

/** Another workgroup is chosen: what was open last is not gone on with from there. */
export const forgetLast = () => setLastOpen();

export function go(to: Place) {
  if (to.kind === "talk") setLastOpen(to.id);
  setPlace(to);
  keep(KEY, to.kind === "talk" ? to.id.toString() : to.kind === "new" ? "list" : to.kind);
}

/** Open a conversation, or the list when it is not known which. */
export const openTalk = (id: bigint) => go(id ? { kind: "talk", id } : { kind: "list" });

/** Put back what was shown when the page was left. Only in the browser, once the page has been taken over. */
export function restorePlace() {
  const was = kept(KEY);
  if (was === "all" || was === "notices") go({ kind: was });
  else if (was && /^\d+$/.test(was)) openTalk(BigInt(was));
}

const PAGE = 30;

type Read = { workgroup: string; also: bigint; talks: Conversation[]; more: boolean; notices: ConversationNotices | undefined };

/** How long changes are gathered before the list is read again. */
const GATHER = 250;

const talksQuery = query(async (workgroup: string, limit: number, also: string): Promise<Read> => {
  const { conversations, more, notices } = await api.console.listConversations({ workgroup, limit, also: BigInt(also) });
  return { workgroup, also: BigInt(also), talks: conversations, more, notices };
}, "conversations");

/** The secretary's conversations, the one used last first, with `also` however long ago it was used. They are read again as something is said or done in one. */
export function createTalks(workgroup: () => string, also: () => bigint | undefined) {
  const [limit, setLimit] = createSignal(PAGE);
  const [failed, setFailed] = createSignal<unknown>();
  const read = createAsync<Read | undefined>((before) =>
    talksQuery(workgroup(), limit(), (also() ?? 0n).toString()).then(
      (now) => {
        setFailed(undefined);
        return now;
      },
      (e: unknown) => {
        setFailed(e);
        return before;
      },
    ),
  );
  let soon: ReturnType<typeof setTimeout> | undefined;
  const again = () => {
    clearTimeout(soon);
    soon = setTimeout(() => void revalidate("conversations"), GATHER);
  };
  onCleanup(() => clearTimeout(soon));
  createEffect(on(pushed, (came) => came && again(), { defer: true }));
  createEffect(on(working, again, { defer: true }));
  const now = () => (read.latest?.workgroup === workgroup() ? read.latest : undefined);
  const talks = createSame(ConversationSchema, () => now()?.talks ?? [], (c) => c.id);
  return {
    talks,
    /** Whether they were read. */
    there: () => now() !== undefined,
    /** Whether the one to be told besides was asked for, and the workgroup does not show it. */
    lacks: (id: bigint) => now()?.also === id && !talks().some((c) => c.id === id),
    more: () => now()?.more ?? false,
    further: () => setLimit((l) => l + PAGE),
    of: (id: bigint) => talks().find((c) => c.id === id),
    /** What was told unasked: how much of it is unread, and the newest. */
    notices: () => now()?.notices,
    failed,
    retry: again,
  };
}

/** The id under which what was told unasked is read, as if it were one conversation. */
export const NOTICES = 0n;

type Said = { workgroup: string; id: bigint; opening: number; readTo: bigint; more: boolean; messages: ConsoleMessage[]; error?: unknown };

// The id is given as text, as what a query is keyed by cannot hold a bigint.
const saidQuery = query(async (workgroup: string, id: string, opening: number): Promise<Said> => {
  const conversation = BigInt(id);
  const notices = conversation === NOTICES;
  const { messages, readTo, more } = await api.console.listMessages(notices ? { workgroup, notices } : { workgroup, conversation });
  return { workgroup, id: conversation, opening, readTo, more: notices && more, messages };
}, "conversation");

/** What is said in one conversation, or what was told unasked, oldest first, with what comes in as it is said. */
export function createTalk(workgroup: () => string, id: () => bigint | undefined) {
  const [came, setCame] = createSignal<ConsoleMessage[]>([]);
  // Each opening reads anew, as what came meanwhile was not kept. Another
  // workgroup is another opening: what was asked for under the last is not of it.
  let openings = 0;
  const chosen = createMemo(workgroup);
  const opened = createMemo(() => {
    chosen();
    const which = id();
    return which === undefined ? undefined : { id: which, opening: ++openings };
  });
  // `had` is what had come when it was asked for, which what is read supersedes.
  const read = createAsync<(Said & { had?: ConsoleMessage[] }) | undefined>(async (before) => {
    const had = untrack(came);
    const of = workgroup();
    const now = opened();
    if (!now) return undefined;
    return saidQuery(of, now.id.toString(), now.opening).then(
      (said) => ({ ...said, had }),
      (error: unknown) => {
        const was = before?.id === now.id && before.workgroup === of ? before : undefined;
        return { workgroup: of, ...now, readTo: was?.readTo ?? 0n, more: was?.more ?? false, messages: was?.messages ?? [], error };
      },
    );
  });
  createEffect(on([workgroup, id], () => setCame([]), { defer: true }));
  const add = (m: ConsoleMessage) => setCame((all) => [...all.filter((x) => x.id !== m.id), m]);
  createEffect(
    on(
      pushed,
      (p) => {
        const which = id();
        if (which === undefined || !p || p.of !== workgroup()) return;
        if (which === NOTICES ? p.m.notice : p.m.conversation === which) add(p.m);
        // One pushed before it was known which conversation it is of.
        else if (!p.m.conversation) void revalidate("conversation");
      },
      { defer: true },
    ),
  );
  const now = createMemo(() => {
    const r = read.latest;
    return r && r.opening === opened()?.opening && r.workgroup === workgroup() ? r : undefined;
  });
  createEffect(() => {
    const r = now();
    if (!r?.had) return;
    const ids = new Set(r.messages.map((m) => m.id));
    const had = new Set(r.had);
    setCame((all) => all.filter((m) => !(had.has(m) && ids.has(m.id))));
  });
  const messages = createSame(ConsoleMessageSchema, () => merged(now()?.messages ?? [], came()), (m) => m.id);
  /** Whether more remain before what an opening has read back to. */
  const [back, setBack] = createSignal<{ opening: number; more: boolean }>();
  const more = () => (back() && back()?.opening === opened()?.opening ? back()?.more : now()?.more) ?? false;
  const older = async () => {
    const at = opened();
    const first = messages()[0];
    if (!at || !first) return;
    const page = await api.console.listMessages({ workgroup: workgroup(), notices: true, before: first.id });
    if (opened() !== at) return;
    setCame((all) => merged(page.messages, all));
    setBack({ opening: at.opening, more: page.more });
  };
  // All that is unread is read in before any of it counts as being on the screen.
  const short = () => {
    const r = now();
    const first = messages()[0];
    return !!r && r.id === NOTICES && !!more() && !!first && first.id > r.readTo + 1n;
  };
  const [lost, setLost] = createSignal<number>();
  const next = createMemo(() => (short() ? messages()[0]?.id : undefined));
  createEffect(
    on(next, (first) => {
      const at = opened()?.opening;
      if (first !== undefined) older().catch(() => setLost(at));
    }),
  );
  return {
    messages,
    /** Whether older notices remain; a conversation is read whole. */
    more,
    older,
    /** Show what was just sent, unless it was pushed already. */
    sent: add,
    /** Whether it was read, with all that is unread unless that could not be had. */
    there: () => now() !== undefined && (!short() || lost() === opened()?.opening),
    /** Whether what is held may be marked as read. */
    whole: () => now() !== undefined && !now()?.error && !short(),
    /** Which opening it is, and how far the owner had read as it began. */
    opening: () => opened()?.opening,
    readTo: () => now()?.readTo,
    failed: () => now()?.error,
    retry: () => revalidate("conversation"),
  };
}

/** Where a conversation that the owner did not begin came from, in words. */
export const SOURCES: { [source: string]: string } = {
  slack: "Slack",
  schedule: "定期の仕事",
  wake: "起床予約",
  arrival: "つなぎ先の知らせ",
  lookout: "見張り",
  approval: "確認の答え",
  worker: "委託の終わり",
};

export const titleOf = (c: Conversation | undefined) => c?.title || (c && SOURCES[c.source] ? `${SOURCES[c.source]}の知らせ` : "（題のない話）");

const [summoned, setSummoned] = createSignal(0);
/** Each time the owner is brought to write somewhere from the page; the conversation opens to it on a phone. */
export { summoned };

/** Bring the owner to write in `to`, from the page beside the conversation. */
export function writeIn(to: Place) {
  go(to);
  setSummoned((n) => n + 1);
}

/** The conversations about a record, read again with the rest. */
export const aboutQuery = query(
  async (workgroup: string, kind: string, id: string) => (await api.console.listConversations({ workgroup, record: { kind, id } })).conversations,
  "conversations",
);
