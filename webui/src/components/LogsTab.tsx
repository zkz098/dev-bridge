import { For, Show, createMemo, createSignal } from "solid-js";
import type { LogEntry } from "../api";

interface Props {
  entries: LogEntry[];
  level: string;
  onLevelChange: (level: string) => void;
  onRefresh: () => void;
}

const levelBadgeClass = (level: string) => {
  const upper = level.toUpperCase();
  if (upper === "ERROR") return "danger";
  if (upper === "WARN") return "warn";
  if (upper === "INFO") return "ok";
  return "";
};

export function LogsTab(props: Props) {
  const [filter, setFilter] = createSignal("");

  const filtered = createMemo(() => {
    const q = filter().trim().toLowerCase();
    if (!q) return props.entries;
    return props.entries.filter(
      (e) =>
        e.level.toLowerCase().includes(q) ||
        e.target.toLowerCase().includes(q) ||
        e.message.toLowerCase().includes(q),
    );
  });

  return (
    <div class="card">
      <div class="between" style="margin-bottom: 10px;">
        <h2>System Logs ({filtered().length})</h2>
        <div class="row">
          <select
            style="width: 120px;"
            value={props.level}
            onChange={(e) => props.onLevelChange(e.currentTarget.value)}
          >
            <option value="ALL">ALL</option>
            <option value="DEBUG">DEBUG+</option>
            <option value="INFO">INFO+</option>
            <option value="WARN">WARN+</option>
            <option value="ERROR">ERROR</option>
          </select>
          <input
            type="text"
            style="width: 220px;"
            value={filter()}
            onInput={(e) => setFilter(e.currentTarget.value)}
            placeholder="Filter target or message..."
          />
          <button class="btn" onClick={props.onRefresh}>Refresh</button>
        </div>
      </div>

      <Show
        when={filtered().length > 0}
        fallback={<p class="muted">No system logs captured at this level.</p>}
      >
        <div class="table-wrap">
          <table>
            <thead>
              <tr>
                <th>Time</th>
                <th>Level</th>
                <th>Target</th>
                <th>Message</th>
              </tr>
            </thead>
            <tbody>
              <For each={filtered()}>
                {(entry) => (
                  <tr>
                    <td class="muted">{new Date(entry.timestamp).toLocaleTimeString()}</td>
                    <td>
                      <span class={`badge ${levelBadgeClass(entry.level)}`}>
                        {entry.level}
                      </span>
                    </td>
                    <td><code class="muted">{entry.target}</code></td>
                    <td><code>{entry.message}</code></td>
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
