import { For, Show, createMemo, createSignal } from "solid-js";
import type { AuditEntry } from "../api";

interface Props {
  entries: AuditEntry[];
  onRefresh: () => void;
}

export function AuditTab(props: Props) {
  const [filter, setFilter] = createSignal("");

  const filtered = createMemo(() => {
    const q = filter().trim().toLowerCase();
    if (!q) return props.entries;
    return props.entries.filter(
      (e) =>
        e.tool.toLowerCase().includes(q) ||
        e.actor.toLowerCase().includes(q) ||
        e.summary.toLowerCase().includes(q) ||
        e.outcome.toLowerCase().includes(q),
    );
  });

  return (
    <div class="card">
      <div class="between" style="margin-bottom: 10px;">
        <h2>Audit Log ({filtered().length})</h2>
        <div class="row">
          <input
            type="text"
            style="width: 220px;"
            value={filter()}
            onInput={(e) => setFilter(e.currentTarget.value)}
            placeholder="Filter tool, actor, summary..."
          />
          <button class="btn" onClick={props.onRefresh}>Refresh</button>
        </div>
      </div>

      <Show
        when={filtered().length > 0}
        fallback={<p class="muted">No audit entries match.</p>}
      >
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Time</th>
                <th>Actor</th>
                <th>Tool</th>
                <th>Summary</th>
                <th>Outcome</th>
                <th>Duration</th>
              </tr>
            </thead>
            <tbody>
              <For each={filtered()}>
                {(entry) => (
                  <tr>
                    <td class="muted">{new Date(entry.timestamp).toLocaleTimeString()}</td>
                    <td><code>{entry.actor}</code></td>
                    <td><code>{entry.tool}</code></td>
                    <td><code>{entry.summary}</code></td>
                    <td>
                      <span class={`badge ${entry.outcome === "ok" ? "ok" : "danger"}`}>
                        {entry.outcome}
                      </span>
                    </td>
                    <td class="muted">{entry.duration_ms}ms</td>
                  </tr>
                )}
              </For>
            </tbody>
          </table>
        </div>
      </Show>
    </div>
  );
}
