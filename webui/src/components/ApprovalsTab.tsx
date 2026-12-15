import { For, Show, createSignal, onCleanup } from "solid-js";
import { api, type PendingApprovalView, type ResolutionKind, type SessionRule } from "../api";

interface Props {
  pending: PendingApprovalView[];
  sessionRules: SessionRule[];
  onRefresh: () => void;
}

export function ApprovalsTab(props: Props) {
  const [nowMs, setNowMs] = createSignal(Date.now());
  const [reasons, setReasons] = createSignal<Record<string, string>>({});
  const [rules, setRules] = createSignal<Record<string, string>>({});
  const [busyId, setBusyId] = createSignal<string | null>(null);
  const [error, setError] = createSignal<string | null>(null);

  const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
  onCleanup(() => window.clearInterval(timer));

  const remainingSecs = (expiresAt: string) => {
    const diff = Math.floor((Date.parse(expiresAt) - nowMs()) / 1000);
    return Math.max(0, diff);
  };

  const resolve = async (item: PendingApprovalView, decision: ResolutionKind) => {
    setBusyId(item.id);
    setError(null);
    try {
      await api.resolveApproval(item.id, {
        decision,
        reason: reasons()[item.id],
        session_rule: rules()[item.id] ?? item.suggested_rule ?? undefined,
      });
      props.onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const removeRule = async (idx: number) => {
    setError(null);
    try {
      await api.removeSessionRule(idx);
      props.onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const clearRules = async () => {
    setError(null);
    try {
      await api.clearSessionRules();
      props.onRefresh();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <div>
      <Show when={error()}>
        <div class="banner error">{error()}</div>
      </Show>

      <div class="card">
        <div class="between" style="margin-bottom: 10px;">
          <h2>Pending Approvals ({props.pending.length})</h2>
          <button class="btn" onClick={props.onRefresh}>Refresh</button>
        </div>
        <Show
          when={props.pending.length > 0}
          fallback={<p class="muted">No pending permission requests. Agent mutations requiring review will appear here in real time.</p>}
        >
          <For each={props.pending}>
            {(item) => (
              <div class="card" style="background: var(--panel-2);">
                <div class="between">
                  <div class="row">
                    <span class="badge warn">{item.request.action}</span>
                    <span class="badge">{item.request.actor}</span>
                  </div>
                  <span class="badge danger">Expires in {remainingSecs(item.expires_at)}s</span>
                </div>

                <pre class="box">{item.request.summary}</pre>
                <Show when={typeof item.request.details?.diff === "string"}>
                  <div class="diff-box">
                    <For each={String(item.request.details.diff).split("\n")}>
                      {(line) => {
                        const cls =
                          line.startsWith("+++") || line.startsWith("---")
                            ? "diff-meta"
                            : line.startsWith("@@")
                              ? "diff-hunk"
                              : line.startsWith("+")
                                ? "diff-add"
                                : line.startsWith("-")
                                  ? "diff-del"
                                  : "diff-ctx";
                        return <div class={`diff-line ${cls}`}>{line || " "}</div>;
                      }}
                    </For>
                  </div>
                </Show>
                <pre class="box">
                  {JSON.stringify(
                    Object.fromEntries(
                      Object.entries(item.request.details).filter(([k]) => k !== "diff"),
                    ),
                    null,
                    2,
                  )}
                </pre>

                <div class="grid-2" style="margin-top: 8px;">
                  <Show when={item.request.action === "run_command"}>
                    <label class="field">
                      Session Command Prefix (for "Approve Session")
                      <input
                        class="mono"
                        type="text"
                        value={rules()[item.id] ?? item.suggested_rule ?? ""}
                        onInput={(e) =>
                          setRules((prev) => ({ ...prev, [item.id]: e.currentTarget.value }))
                        }
                        placeholder="e.g. cargo test"
                      />
                    </label>
                  </Show>
                  <label class="field">
                    Denial Reason (sent back to AI if denied)
                    <input
                      type="text"
                      value={reasons()[item.id] ?? ""}
                      onInput={(e) =>
                        setReasons((prev) => ({ ...prev, [item.id]: e.currentTarget.value }))
                      }
                      placeholder="Optional reason for denying"
                    />
                  </label>
                </div>

                <div class="row">
                  <button
                    class="btn success"
                    disabled={busyId() === item.id}
                    onClick={() => resolve(item, "approve_once")}
                  >
                    Approve Once
                  </button>
                  <button
                    class="btn primary"
                    disabled={busyId() === item.id}
                    onClick={() => resolve(item, "approve_session")}
                  >
                    Approve Session
                  </button>
                  <button
                    class="btn danger"
                    disabled={busyId() === item.id}
                    onClick={() => resolve(item, "deny")}
                  >
                    Deny
                  </button>
                </div>
              </div>
            )}
          </For>
        </Show>
      </div>

      <div class="card">
        <div class="between" style="margin-bottom: 10px;">
          <h3>Session Allow Rules ({props.sessionRules.length})</h3>
          <Show when={props.sessionRules.length > 0}>
            <button class="btn danger" onClick={clearRules}>Clear All</button>
          </Show>
        </div>
        <Show
          when={props.sessionRules.length > 0}
          fallback={<p class="muted">No temporary session rules active.</p>}
        >
          <div class="row">
            <For each={props.sessionRules}>
              {(rule, idx) => (
                <span class="badge ok">
                  <code>{rule.kind}: {rule.value}</code>
                  <button
                    class="btn"
                    style="padding: 1px 6px; font-size: 0.75rem;"
                    onClick={() => removeRule(idx())}
                  >
                    ×
                  </button>
                </span>
              )}
            </For>
          </div>
        </Show>
      </div>
    </div>
  );
}
