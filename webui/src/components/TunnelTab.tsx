import { Show, createEffect, createSignal } from "solid-js";
import { api, type AppConfig, type TunnelStatusSnapshot } from "../api";

interface Props {
  config: AppConfig | null;
  tokenConfigured: boolean;
  tunnel: TunnelStatusSnapshot | null;
  onRefresh: () => void;
}

const linesToArray = (raw: string) =>
  raw
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);

export function TunnelTab(props: Props) {
  const [enabled, setEnabled] = createSignal(false);
  const [bin, setBin] = createSignal("cloudflared");
  const [extraArgs, setExtraArgs] = createSignal("");
  const [tokenInput, setTokenInput] = createSignal("");
  const [clearToken, setClearToken] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [banner, setBanner] = createSignal<{ kind: "success" | "error"; text: string } | null>(null);

  createEffect(() => {
    const cfg = props.config;
    if (!cfg) return;
    setEnabled(cfg.tunnel.enabled);
    setBin(cfg.tunnel.cloudflared_bin);
    setExtraArgs(cfg.tunnel.extra_args.join("\n"));
  });

  const runAction = async (action: () => Promise<unknown>) => {
    setBusy(true);
    setBanner(null);
    try {
      await action();
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const saveSettings = async (e: Event) => {
    e.preventDefault();
    const cfg = props.config;
    if (!cfg) return;
    setBusy(true);
    setBanner(null);
    try {
      const resp = await api.updateConfig({
        workspaces: cfg.workspaces,
        allowed_hosts: cfg.allowed_hosts,
        approval: cfg.approval,
        shell: cfg.shell,
        tunnel: {
          enabled: enabled(),
          cloudflared_bin: bin(),
          extra_args: linesToArray(extraArgs()),
          token: tokenInput().trim() || undefined,
          clear_token: clearToken(),
        },
      });
      setTokenInput("");
      setClearToken(false);
      setBanner({ kind: "success", text: resp.message });
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const badgeClass = () => {
    const st = props.tunnel?.state;
    if (st === "running") return "ok";
    if (st === "starting") return "warn";
    if (st === "error") return "danger";
    return "";
  };

  return (
    <div>
      <Show when={banner()}>
        {(b) => <div class={`banner ${b().kind}`}>{b().text}</div>}
      </Show>

      <div class="card">
        <div class="between" style="margin-bottom: 10px;">
          <div class="row">
            <h2>Managed Cloudflare Tunnel</h2>
            <span class={`badge ${badgeClass()}`}>
              {props.tunnel?.state ?? "unknown"}
            </span>
            <Show when={props.tunnel?.pid !== null && props.tunnel?.pid !== undefined}>
              <span class="badge">PID {props.tunnel?.pid}</span>
            </Show>
            <span class={`badge ${props.tokenConfigured ? "ok" : "warn"}`}>
              {props.tokenConfigured ? "Token Configured" : "No Token"}
            </span>
          </div>

          <div class="row">
            <button class="btn success" disabled={busy()} onClick={() => void runAction(api.startTunnel)}>
              Start
            </button>
            <button class="btn primary" disabled={busy()} onClick={() => void runAction(api.restartTunnel)}>
              Restart
            </button>
            <button class="btn danger" disabled={busy()} onClick={() => void runAction(api.stopTunnel)}>
              Stop
            </button>
            <button class="btn" disabled={busy()} onClick={props.onRefresh}>
              Refresh
            </button>
          </div>
        </div>

        <Show when={props.tunnel?.last_error}>
          {(err) => <div class="banner error">{err()}</div>}
        </Show>

        <div class="banner">
          <strong>Cloudflare Zero Trust Public Hostname 填写参考：</strong>
          Service Type 选择 <code>HTTP</code>，URL 填写{" "}
          <code>{props.config?.bind_addr ?? "127.0.0.1:8787"}</code>，Path 留空，并在{" "}
          <code>Config → Allowed HTTP Host Headers</code> 中添加你的公网域名。
        </div>
      </div>

      <form class="card" onSubmit={saveSettings}>
        <h3>Tunnel Configuration</h3>
        <div class="grid-2">
          <label class="field">
            cloudflared Binary Path
            <input
              class="mono"
              type="text"
              value={bin()}
              onInput={(e) => setBin(e.currentTarget.value)}
            />
          </label>
          <label class="field">
            Tunnel Token (leave blank to keep existing)
            <input
              class="mono"
              type="password"
              value={tokenInput()}
              onInput={(e) => setTokenInput(e.currentTarget.value)}
              placeholder={props.tokenConfigured ? "•••••••• (configured)" : "Paste eyJh... token"}
            />
          </label>
        </div>

        <label class="field">
          Extra Arguments (one per line, e.g. --protocol http2)
          <textarea
            class="mono"
            value={extraArgs()}
            onInput={(e) => setExtraArgs(e.currentTarget.value)}
          />
        </label>

        <div class="row" style="margin-bottom: 12px;">
          <label class="row" style="cursor: pointer;">
            <input
              type="checkbox"
              checked={enabled()}
              onChange={(e) => setEnabled(e.currentTarget.checked)}
            />
            <span>Auto-start tunnel when dev-bridge boots</span>
          </label>
          <Show when={props.tokenConfigured}>
            <label class="row" style="cursor: pointer;">
              <input
                type="checkbox"
                checked={clearToken()}
                onChange={(e) => setClearToken(e.currentTarget.checked)}
              />
              <span>Clear stored token</span>
            </label>
          </Show>
        </div>

        <button class="btn primary" type="submit" disabled={busy()}>
          Save Tunnel Settings
        </button>
      </form>

      <div class="card">
        <h3>Recent cloudflared Logs</h3>
        <Show
          when={(props.tunnel?.recent_logs.length ?? 0) > 0}
          fallback={<p class="muted">No tunnel logs captured yet.</p>}
        >
          <pre class="box">{props.tunnel?.recent_logs.join("\n")}</pre>
        </Show>
      </div>
    </div>
  );
}
