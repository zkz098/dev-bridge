import { Show, createEffect, createSignal } from "solid-js";
import { api, type AppConfig, type UpdateStatusSnapshot } from "../api";

interface Props {
  config: AppConfig | null;
  update: UpdateStatusSnapshot | null;
  onRefresh: () => void;
}

const linesToArray = (raw: string) =>
  raw
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);

const formatBytes = (bytes: number) => {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
};

export function UpdateTab(props: Props) {
  const [manifestUrl, setManifestUrl] = createSignal("");
  const [prefixes, setPrefixes] = createSignal("");
  const [pinsFile, setPinsFile] = createSignal("");
  const [epochFile, setEpochFile] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [banner, setBanner] = createSignal<{ kind: "success" | "error"; text: string } | null>(null);

  createEffect(() => {
    const cfg = props.config?.update;
    if (!cfg) return;
    setManifestUrl(cfg.manifest_url);
    setPrefixes(cfg.allowed_url_prefixes.join("\n"));
    setPinsFile(cfg.pins_file ?? "");
    setEpochFile(cfg.epoch_file ?? "");
  });

  const runAction = async (action: () => Promise<UpdateStatusSnapshot>) => {
    setBusy(true);
    setBanner(null);
    try {
      await action();
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
      props.onRefresh();
    } finally {
      setBusy(false);
    }
  };

  const saveConfig = async (e: Event) => {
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
        update: {
          manifest_url: manifestUrl().trim(),
          allowed_url_prefixes: linesToArray(prefixes()),
          pins_file: pinsFile().trim() || null,
          epoch_file: epochFile().trim() || null,
          max_archive_bytes: cfg.update.max_archive_bytes,
        },
      });
      setBanner({ kind: "success", text: resp.message });
      props.onRefresh();
    } catch (err) {
      setBanner({ kind: "error", text: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };

  const progressPct = () => {
    const u = props.update;
    if (!u || !u.total_bytes || u.total_bytes <= 0) return 0;
    return Math.min(100, Math.round((u.downloaded_bytes / u.total_bytes) * 100));
  };

  const stateBadge = () => {
    const st = props.update?.state;
    if (st === "up_to_date" || st === "installed_restart_required") return "ok";
    if (st === "update_available" || st === "downloading" || st === "checking") return "warn";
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
            <h2>Self-Update (sigilup Ed25519 + ML-DSA-65)</h2>
            <Show when={props.update}>
              {(u) => (
                <>
                  <span class="badge">Current: v{u().current_version}</span>
                  <span class={`badge ${stateBadge()}`}>{u().state}</span>
                  <span class={`badge ${u().pins_configured ? "ok" : "warn"}`}>
                    {u().pins_configured ? "Pins Configured" : "No Pins File"}
                  </span>
                </>
              )}
            </Show>
          </div>

          <div class="row">
            <button
              class="btn primary"
              disabled={busy() || props.update?.state === "downloading"}
              onClick={() => void runAction(api.checkUpdate)}
            >
              Check for Updates
            </button>
            <button
              class="btn success"
              disabled={
                busy() ||
                props.update?.state === "downloading" ||
                props.update?.state !== "update_available"
              }
              onClick={() => void runAction(api.applyUpdate)}
            >
              Download &amp; Install
            </button>
            <button class="btn" disabled={busy()} onClick={props.onRefresh}>
              Refresh
            </button>
          </div>
        </div>

        <Show when={props.update?.last_error}>
          {(err) => <div class="banner error">{err()}</div>}
        </Show>

        <Show when={props.update?.state === "installed_restart_required"}>
          <div class="banner success">
            Verified update v{props.update?.available_version} installed! Restart the{" "}
            <code>dev-bridge</code> process to activate the new version.
          </div>
        </Show>

        <Show when={props.update?.available_version && props.update?.state !== "installed_restart_required"}>
          <div class="banner">
            <strong>Available: v{props.update?.available_version}</strong>
            <Show when={props.update?.asset_size}>
              {(sz) => <span> ({formatBytes(sz())})</span>}
            </Show>
            <Show when={props.update?.asset_url}>
              {(url) => <div class="muted" style="margin-top: 4px;"><code>{url()}</code></div>}
            </Show>
          </div>
        </Show>

        <Show when={props.update?.state === "downloading"}>
          <div style="margin-top: 10px;">
            <div class="between muted">
              <span>Downloading &amp; verifying BLAKE3 + SHA-512...</span>
              <span>
                {formatBytes(props.update?.downloaded_bytes ?? 0)}
                {props.update?.total_bytes ? ` / ${formatBytes(props.update.total_bytes)} (${progressPct()}%)` : ""}
              </span>
            </div>
            <div style="height: 8px; background: var(--bg); border-radius: 999px; overflow: hidden; margin-top: 6px; border: 1px solid var(--border);">
              <div style={`height: 100%; width: ${progressPct()}%; background: var(--accent);`} />
            </div>
          </div>
        </Show>
      </div>

      <form class="card" onSubmit={saveConfig}>
        <h3>Update Source &amp; Trust Root</h3>
        <label class="field">
          Signed Manifest URL (latest.hsig.json)
          <input
            class="mono"
            type="text"
            value={manifestUrl()}
            onInput={(e) => setManifestUrl(e.currentTarget.value)}
          />
        </label>

        <div class="grid-2">
          <label class="field">
            sigilup-pins.json Path (Trust Root)
            <input
              class="mono"
              type="text"
              value={pinsFile()}
              onInput={(e) => setPinsFile(e.currentTarget.value)}
              placeholder="./sigilup-pins.json"
            />
          </label>
          <label class="field">
            Anti-Rollback Epoch File Path (optional)
            <input
              class="mono"
              type="text"
              value={epochFile()}
              onInput={(e) => setEpochFile(e.currentTarget.value)}
              placeholder="./epoch.json"
            />
          </label>
        </div>

        <label class="field">
          Allowed Download URL Prefixes (one per line)
          <textarea
            class="mono"
            value={prefixes()}
            onInput={(e) => setPrefixes(e.currentTarget.value)}
          />
        </label>

        <button class="btn primary" type="submit" disabled={busy()}>
          Save Update Settings
        </button>
      </form>
    </div>
  );
}
