import { inboxQuery } from "./data";
import { createKept } from "./kept";

/** What waits for the owner, counted the same wherever it is shown. */
export function useWaiting() {
  const inbox = createKept(() => inboxQuery());
  const approvals = () => (inbox()?.approvals ?? []).filter((a) => a.status === "pending");
  const held = () => inbox()?.held ?? [];
  const claudeLoginLost = () => (inbox()?.claudeLoginLostAtMs ?? 0n) > 0n;
  return {
    there: () => inbox() !== undefined,
    approvals,
    held,
    claudeLoginLost,
    count: () => approvals().length + held().length + (claudeLoginLost() ? 1 : 0),
  };
}

/** The element of a request in the conversation. */
export const approvalId = (id: bigint | string) => `approval-${id}`;
