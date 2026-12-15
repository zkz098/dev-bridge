import { For, Show, createMemo, createSignal } from "solid-js";
import { api, type AuditEntry } from "../api";

interface Props {
  entries: AuditEntry[];
  onRefresh: () => void;
}

export function AuditTab(props: Props) {
  const [filter, setFilter] = createSignal("");
  const [busyId, setBusyId] = createSignal<string | null>(null);
  const [banner, setBanner] = createSignal<{ kind: "success" | "error"; text: string } | null>(null);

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

  const handleRollback = async (entry: AuditEntry) => {
    if (!entry.rollback_id) return;
    if (!window.confirm(`Rollback ${entry.tool} (${entry.summary})?`)) return;
    setBusyId(entry.rollback_id);
    setBanner(null);
    try {
      const res = await api.rollbackAudit(entry.rollback_id);
      setBanner({
        kind: "success",
        text: `Rolled back ${res.tool}: restored ${res.restored.length} file(s), removed ${res.removed.length} file(s).`,
      });
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusyId(null);
    }
  };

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

      <Show when={banner()}>
        {(b) => <div class={`banner ${b().kind}`}>{b().text}</div>}
      </Show>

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
                <th>Action</th>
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
                    <td>
                      <Show when={entry.rollback_id}>
                        {(rbId) => (
                          <Show
                            when={!entry.rolled_back}
                            fallback={<span class="badge">rolled back</span>}
                          >
                            <button
                              class="btn"
                              style="padding: 3px 9px; font-size: 0.78rem;"
                              disabled={busyId() === rbId()}
                              onClick={() => handleRollback(entry)}
                            >
                              {busyId() === rbId() ? "Rolling back..." : "Rollback"}
                            </button>
                          </Show>
                        )}
                      </Show>
                    </td>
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
