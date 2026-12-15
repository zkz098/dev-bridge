import { For, Show, createSignal } from "solid-js";
import { api, type TaskSnapshot } from "../api";

interface Props {
  tasks: TaskSnapshot[];
  onRefresh: () => void;
}

export function TasksTab(props: Props) {
  const [busyId, setBusyId] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);

  const kill = async (id: string) => {
    setBusyId(id);
    setError(null);
    try {
      await api.killTask(id);
      props.onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  return (
    <div class="card">
      <div class="between" style="margin-bottom: 10px;">
        <h2>Shell Tasks ({props.tasks.length})</h2>
        <button class="btn" onClick={props.onRefresh}>Refresh</button>
      </div>
      <Show when={error()}>
        <div class="banner error">{error()}</div>
      </Show>
      <Show
        when={props.tasks.length > 0}
        fallback={<p class="muted">No shell tasks recorded yet.</p>}
      >
        <For each={props.tasks}>
          {(task) => (
            <div class="card" style="background: var(--panel-2);">
              <div class="between">
                <div class="row">
                  <span
                    class={`badge ${
                      task.status === "running"
                        ? "warn"
                        : task.status === "completed"
                          ? "ok"
                          : "danger"
                    }`}
                  >
                    {task.status}
                  </span>
                  <Show when={task.exit_code !== null}>
                    <span class="badge">exit {task.exit_code}</span>
                  </Show>
                  <Show when={task.truncated}>
                    <span class="badge warn">
                      tail ({task.dropped_bytes}B dropped)
                    </span>
                  </Show>
                  <code class="muted">{task.task_id}</code>
                </div>
                <Show when={task.status === "running"}>
                  <button
                    class="btn danger"
                    disabled={busyId() === task.task_id}
                    onClick={() => kill(task.task_id)}
                  >
                    Kill Task
                  </button>
                </Show>
              </div>
              <pre class="box">$ {task.command}</pre>
              <Show when={task.stdout}>
                <div class="muted">stdout</div>
                <pre class="box">{task.stdout}</pre>
              </Show>
              <Show when={task.stderr}>
                <div class="muted">stderr</div>
                <pre class="box">{task.stderr}</pre>
              </Show>
            </div>
          )}
        </For>
      </Show>
    </div>
  );
}
