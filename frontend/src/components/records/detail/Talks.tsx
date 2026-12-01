import { createAsync } from "@solidjs/router";
import { Show } from "solid-js";
import { Button, Keyed, List, ListRow } from "~/components/ui";
import { Speaker } from "~/gen/famulen/v1/console_pb";
import * as icons from "~/lib/icons";
import { useOwner } from "~/lib/owner";
import { aboutOf, excerptOf, type Rec } from "~/lib/records";
import { aboutQuery, titleOf, writeIn } from "~/lib/talks";
import { setSelection } from "~/lib/view";
import { workgroup } from "~/lib/workgroup";

/** The conversations about a record: one is gone on with, or another begun, with the record put beside what is said. */
export default function Talks(props: { record: Rec }) {
  const owner = useOwner();
  const r = () => props.record;
  const talks = createAsync(() => aboutQuery(workgroup(), r().kind, r().id));
  const about = () => setSelection(aboutOf(r()), { kind: r().kind, id: r().id });
  return (
    <section class="rec-section rec-talks" aria-label="この記録についての話">
      <header class="rec-head">
        <h3 class="grow">話</h3>
        <Button
          small
          icon={icons.messagePlus}
          onClick={() => {
            about();
            writeIn({ kind: "new" });
          }}
        >
          新しい話
        </Button>
      </header>
      <Show when={(talks()?.length ?? 0) > 0} fallback={<p class="sub">まだ話していない。ここから話しかけると、この記録の話になる</p>}>
        <List label="この記録についての話">
          <Keyed each={talks() ?? []} by={(c) => c.id}>
            {(c) => {
              const open = () => {
                about();
                writeIn({ kind: "talk", id: c().id });
              };
              const last = () => c().last;
              return (
                <ListRow
                  onPick={open}
                  title={
                    <button type="button" class="item-pick" onClick={open}>
                      {titleOf(c())}
                    </button>
                  }
                  sub={
                    <Show when={last()}>
                      {(m) => `${m().who === Speaker.OWNER ? "あなた" : owner.aide()}：${excerptOf(m().text, 60)}`}
                    </Show>
                  }
                  end={
                    <Show when={c().unread > 0}>
                      <span class="talk-count" aria-label={`未読 ${c().unread}`}>
                        {c().unread}
                      </span>
                    </Show>
                  }
                />
              );
            }}
          </Keyed>
        </List>
      </Show>
    </section>
  );
}
