import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import {
  api,
  errorText,
  type AppInfo,
  type BackupInfo,
  type Check,
  type Federation,
  type LogLine,
  type Registration,
  type SettingsView,
  type UpdateOutcome,
} from "./api";
import { Icon } from "./icons";

type Tab = "overview" | "invite" | "backups" | "settings" | "logs";
const TABS: Tab[] = ["overview", "invite", "backups", "settings", "logs"];

/** Runs an action with busy state and a translated error. */
function useAction() {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
    } catch (e) {
      setError(errorText(t, e));
    }
    setBusy(false);
  };
  return { busy, error, run };
}

function CopyButton({ text }: { text: string }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="secondary"
      onClick={() => void navigator.clipboard.writeText(text).then(() => setCopied(true))}
    >
      <Icon name={copied ? "check" : "copy"} /> {copied ? t("common.copied") : t("common.copy")}
    </button>
  );
}

export function Dashboard({ info, refresh }: { info: AppInfo; refresh: () => Promise<void> }) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<Tab>("overview");
  const settings = info.settings!;
  return (
    <div className="stack">
      <StatusCard info={info} refresh={refresh} />
      <nav className="tabs" role="tablist">
        {TABS.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className={tab === id ? "active" : ""}
            onClick={() => setTab(id)}
          >
            {t(`tabs.${id}`)}
          </button>
        ))}
      </nav>
      <section className="card" role="tabpanel">
        {tab === "overview" && <SelfTest running={info.status.phase === "running"} />}
        {tab === "invite" && (
          <>
            <Invite settings={settings} running={info.status.phase === "running"} />
            <Recovery settings={settings} running={info.status.phase === "running"} />
          </>
        )}
        {tab === "backups" && <Backups running={info.status.phase === "running"} refresh={refresh} />}
        {tab === "settings" && <SettingsForm info={info} settings={settings} refresh={refresh} />}
        {tab === "logs" && <Logs />}
      </section>
    </div>
  );
}

function StatusCard({ info, refresh }: { info: AppInfo; refresh: () => Promise<void> }) {
  const { t, i18n } = useTranslation();
  const { status } = info;
  const { busy, error, run } = useAction();
  const running = status.phase === "running";
  const url = status.public_url ?? "";
  const since =
    status.started_at &&
    new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium", timeStyle: "short" }).format(
      new Date(status.started_at * 1000),
    );
  return (
    <section className="card stack">
      <div className="row">
        <span className={`pill ${status.phase}`}>{t(`status.${status.phase}`)}</span>
        {since && running && <span className="muted small">{t("status.since", { time: since })}</span>}
        <div className="spacer" />
        {running || status.phase === "starting" ? (
          <button type="button" className="secondary" disabled={busy || !running} onClick={() => void run(async () => { await api.stop(); await refresh(); })}>
            <Icon name="stop" /> {t("status.stop")}
          </button>
        ) : (
          <button type="button" disabled={busy || status.phase === "stopping"} onClick={() => void run(async () => { await api.start(); await refresh(); })}>
            <Icon name="play" /> {t("status.start")}
          </button>
        )}
        <button type="button" className="secondary" title={t("status.quit")} aria-label={t("status.quit")} onClick={() => void api.quit()}>
          <Icon name="power" />
        </button>
      </div>
      {status.error && <p className="error">{t("errors.start_failed", { message: status.error })}</p>}
      {error && <p className="error">{error}</p>}
      <dl className="facts">
        <dt>{t("status.address")}</dt>
        <dd className="row">
          <code>{url}</code>
          <CopyButton text={url} />
          <button type="button" className="secondary" disabled={!running} onClick={() => void api.openUrl(url)}>
            <Icon name="external" /> {t("status.openWeb")}
          </button>
        </dd>
        <dt>{t("status.serverName")}</dt>
        <dd>
          <code>@{info.settings?.admin}:{status.server_name}</code>
        </dd>
      </dl>
      {status.lan && (
        <>
          <p className="note small">{t("status.lanNote", { url })}</p>
          {status.fingerprint && (
            <p className="muted small">
              {t("status.fingerprint")} <code className="wrap">{status.fingerprint}</code>
            </p>
          )}
        </>
      )}
      <p className="muted small">{t("status.offlineNote")}</p>
    </section>
  );
}

function CheckList({ checks }: { checks: Check[] }) {
  const { t } = useTranslation();
  return (
    <ul className="checks">
      {checks.map((c, i) => (
        <li key={`${c.id}-${i}`} className={c.level}>
          <Icon name={c.level === "ok" ? "ok" : c.level === "warn" ? "warn" : "fail"} size={18} />
          <span>{t(`selftest.${c.code}`, c.params)}</span>
        </li>
      ))}
    </ul>
  );
}

function SelfTest({ running }: { running: boolean }) {
  const { t } = useTranslation();
  const [checks, setChecks] = useState<Check[] | null>(null);
  const { busy, error, run } = useAction();
  const check = () => run(async () => setChecks(await api.selfTest()));

  useEffect(() => {
    if (running) void check();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [running]);

  return (
    <div className="stack">
      <div className="row">
        <h2>{t("selftest.title")}</h2>
        <div className="spacer" />
        <button type="button" className="secondary" disabled={busy || !running} onClick={() => void check()}>
          <Icon name="refresh" /> {busy ? t("selftest.running") : t("selftest.run")}
        </button>
      </div>
      {error && <p className="error">{error}</p>}
      {checks && <CheckList checks={checks} />}
    </div>
  );
}

const USES = [1, 5, 25, 0];
const DAYS = [1, 7, 30, 0];

function Invite({ settings, running }: { settings: SettingsView; running: boolean }) {
  const { t } = useTranslation();
  const [uses, setUses] = useState(1);
  const [days, setDays] = useState(7);
  const [link, setLink] = useState<string | null>(null);
  const { busy, error, run } = useAction();
  return (
    <div className="stack">
      <h2>{t("invite.title")}</h2>
      <p>{t("invite.text")}</p>
      {settings.registration === "open" && <p className="note small">{t("invite.notInviteMode")}</p>}
      {settings.registration === "closed" && <p className="note small">{t("invite.closedMode")}</p>}
      <div className="row">
        <label>
          {t("invite.uses")}{" "}
          <select value={uses} onChange={(e) => setUses(Number(e.target.value))}>
            {USES.map((n) => (
              <option key={n} value={n}>
                {n === 0 ? t("invite.unlimited") : t("invite.uses", { count: n })}
              </option>
            ))}
          </select>
        </label>
        <label>
          {t("invite.days")}{" "}
          <select value={days} onChange={(e) => setDays(Number(e.target.value))}>
            {DAYS.map((n) => (
              <option key={n} value={n}>
                {n === 0 ? t("invite.unlimited") : t("invite.days", { count: n })}
              </option>
            ))}
          </select>
        </label>
        <button
          type="button"
          disabled={busy || !running || settings.registration === "closed"}
          onClick={() => void run(async () => setLink(await api.createInvite(uses || null, days || null)))}
        >
          {t("invite.create")}
        </button>
      </div>
      {error && <p className="error">{error}</p>}
      {link && (
        <div className="row">
          <code className="wrap">{link}</code>
          <CopyButton text={link} />
        </div>
      )}
      <p className="muted small">{t("invite.more")}</p>
    </div>
  );
}

/** A password reset link for someone (usually the operator) who can't log in. */
function Recovery({ settings, running }: { settings: SettingsView; running: boolean }) {
  const { t } = useTranslation();
  const [username, setUsername] = useState(settings.admin);
  const [disable2fa, setDisable2fa] = useState(false);
  const [link, setLink] = useState<string | null>(null);
  const { busy, error, run } = useAction();
  return (
    <div className="stack">
      <h2>{t("recovery.title")}</h2>
      <p>{t("recovery.text")}</p>
      <div className="row">
        <label>
          {t("recovery.username")}{" "}
          <input value={username} maxLength={32} spellCheck={false} onChange={(e) => setUsername(e.target.value.toLowerCase())} />
        </label>
        <label className="inline">
          <input type="checkbox" checked={disable2fa} onChange={(e) => setDisable2fa(e.target.checked)} />
          {t("recovery.disable2fa")}
        </label>
        <button
          type="button"
          disabled={busy || !running || !username.trim()}
          onClick={() => void run(async () => setLink(await api.recoverAccount(username.trim(), disable2fa)))}
        >
          {t("recovery.create")}
        </button>
      </div>
      {!running && <p className="note small">{t("recovery.notRunning")}</p>}
      {error && <p className="error">{error}</p>}
      {link && (
        <>
          <div className="row">
            <code className="wrap">{link}</code>
            <CopyButton text={link} />
          </div>
          <p className="muted small">{t("recovery.linkNote")}</p>
        </>
      )}
    </div>
  );
}

function formatSize(bytes: number): string {
  const units = ["B", "KB", "MB", "GB"];
  let n = bytes;
  let i = 0;
  while (n >= 1024 && i < units.length - 1) {
    n /= 1024;
    i++;
  }
  return `${n.toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}

function Backups({ running, refresh }: { running: boolean; refresh: () => Promise<void> }) {
  const { t, i18n } = useTranslation();
  const [list, setList] = useState<BackupInfo[]>([]);
  const [message, setMessage] = useState<string | null>(null);
  const [confirming, setConfirming] = useState(false);
  const { busy, error, run } = useAction();
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage, { dateStyle: "medium", timeStyle: "short" });
  const load = async () => setList(await api.backups());

  useEffect(() => {
    void api.backups().then(setList);
  }, []);

  return (
    <div className="stack">
      <h2>{t("tabs.backups")}</h2>
      <p>{t("backups.text")}</p>
      <div className="row">
        <button
          type="button"
          disabled={busy || !running}
          onClick={() =>
            void run(async () => {
              const path = await api.backupNow();
              setMessage(t("backups.done", { path }));
              await load();
            })
          }
        >
          <Icon name="backup" /> {busy ? t("common.working") : t("backups.now")}
        </button>
        <button type="button" className="secondary" disabled={busy} onClick={() => setConfirming(true)}>
          <Icon name="restore" /> {t("backups.restore")}
        </button>
        <button type="button" className="secondary" onClick={() => void api.openBackupsFolder()}>
          <Icon name="folder" /> {t("backups.folder")}
        </button>
      </div>
      {confirming && (
        <div className="note row">
          <span>{t("backups.restoreConfirm")}</span>
          <button
            type="button"
            className="danger"
            onClick={() => {
              setConfirming(false);
              void run(async () => {
                if (await api.restoreBackup()) setMessage(t("backups.restored"));
                await load();
                await refresh();
              });
            }}
          >
            {t("common.yes")}
          </button>
          <button type="button" className="secondary" onClick={() => setConfirming(false)}>
            {t("common.no")}
          </button>
        </div>
      )}
      {message && <p className="ok-text small">{message}</p>}
      {error && <p className="error">{error}</p>}
      {list.length === 0 ? (
        <p className="muted">{t("backups.none")}</p>
      ) : (
        <ul className="plain">
          {list.map((b) => (
            <li key={b.name} className="row">
              <span>{date.format(new Date(b.created * 1000))}</span>
              <span className="muted small">
                {formatSize(b.size)} · {b.automatic ? t("backups.auto") : t("backups.manual")}
              </span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function SettingsForm({ info, settings, refresh }: { info: AppInfo; settings: SettingsView; refresh: () => Promise<void> }) {
  const { t } = useTranslation();
  const [registration, setRegistration] = useState<Registration>(settings.registration);
  const [federation, setFederation] = useState<Federation>(settings.federation);
  const [allowlist, setAllowlist] = useState(settings.federation_allowlist.join("\n"));
  const [blocklist, setBlocklist] = useState(settings.federation_blocklist.join("\n"));
  const [voice, setVoice] = useState(settings.voice);
  const [upnp, setUpnp] = useState(settings.upnp);
  const [gateway, setGateway] = useState(settings.upnp_gateway ?? "");
  const [daily, setDaily] = useState(settings.backup_daily);
  const [keep, setKeep] = useState(settings.backup_keep);
  const [email, setEmail] = useState(settings.acme_email ?? "");
  const [saved, setSaved] = useState(false);
  const { busy, error, run } = useAction();

  return (
    <form
      className="stack"
      onSubmit={(e) => {
        e.preventDefault();
        setSaved(false);
        void run(async () => {
          await api.updateSettings({
            registration,
            federation,
            federation_allowlist: allowlist,
            federation_blocklist: blocklist,
            voice,
            upnp,
            upnp_gateway: gateway.trim() || null,
            backup_daily: daily,
            backup_keep: keep,
            acme_email: email.trim() || null,
          });
          setSaved(true);
          await refresh();
        });
      }}
    >
      <h2>{t("tabs.settings")}</h2>
      <p className="muted small">{t("settings.text")}</p>
      <fieldset>
        <legend>{t("setup.registration")}</legend>
        {(["invite", "open", "closed"] as const).map((r) => (
          <label key={r} className="inline">
            <input type="radio" name="registration" checked={registration === r} onChange={() => setRegistration(r)} />
            {t(`setup.registration_${r}`)}
          </label>
        ))}
      </fieldset>
      {settings.mode === "internet" ? (
        <fieldset>
          <legend>{t("federation.title")}</legend>
          {(["open", "allowlist", "closed"] as const).map((f) => (
            <label key={f} className="inline">
              <input type="radio" name="federation" checked={federation === f} onChange={() => setFederation(f)} />
              {t(`federation.mode_${f}`)}
            </label>
          ))}
          {federation === "allowlist" && (
            <label>
              {t("federation.allowlist")}
              <textarea
                rows={3}
                spellCheck={false}
                value={allowlist}
                placeholder="chat.example.org"
                onChange={(e) => setAllowlist(e.target.value)}
              />
            </label>
          )}
          {federation !== "closed" && (
            <label>
              {t("federation.blocklist")}
              <textarea
                rows={3}
                spellCheck={false}
                value={blocklist}
                placeholder="spam.example.net"
                onChange={(e) => setBlocklist(e.target.value)}
              />
            </label>
          )}
          <p className="muted small">{t(federation === "closed" ? "federation.closedHint" : "federation.listHint")}</p>
        </fieldset>
      ) : (
        <p className="muted small">{t("federation.lan")}</p>
      )}
      <label className="inline">
        <input type="checkbox" checked={voice} disabled={!info.status.voice_available} onChange={(e) => setVoice(e.target.checked)} />
        {t("settings.voice")}
      </label>
      {settings.mode === "internet" && (
        <>
          <label className="inline">
            <input type="checkbox" checked={upnp} onChange={(e) => setUpnp(e.target.checked)} />
            {t("settings.upnp")}
          </label>
          <RouterCheck gateway={gateway} setGateway={setGateway} />
          <label>
            {t("settings.email")}
            <input type="email" value={email} onChange={(e) => setEmail(e.target.value)} />
          </label>
        </>
      )}
      <label className="inline">
        <input type="checkbox" checked={daily} onChange={(e) => setDaily(e.target.checked)} />
        {t("settings.backupDaily")}
      </label>
      <label className="inline">
        {t("settings.backupKeep")}
        <input type="number" min={1} max={100} value={keep} className="narrow" onChange={(e) => setKeep(Number(e.target.value) || 1)} />
      </label>
      <div className="row">
        <button type="submit" disabled={busy}>
          {busy ? t("common.working") : t("common.save")}
        </button>
        {saved && <span className="ok-text small">{t("settings.saved")}</span>}
      </div>
      {error && <p className="error">{error}</p>}
      <hr />
      <Autostart initial={info.autostart} />
      <p className="muted small">{t("settings.dataDir", { dir: info.data_dir })}</p>
      <Version version={info.version} updates={info.updates} />
    </form>
  );
}

function RouterCheck({ gateway, setGateway }: { gateway: string; setGateway: (g: string) => void }) {
  const { t } = useTranslation();
  const [checks, setChecks] = useState<Check[] | null>(null);
  const { busy, error, run } = useAction();
  return (
    <div className="stack">
      <label>
        {t("settings.gateway")}
        <input
          value={gateway}
          placeholder={t("settings.gatewayAuto")}
          inputMode="decimal"
          spellCheck={false}
          onChange={(e) => setGateway(e.target.value)}
        />
      </label>
      <p className="muted small">{t("settings.gatewayHint")}</p>
      <div className="row">
        <button
          type="button"
          className="secondary"
          disabled={busy}
          onClick={() => void run(async () => setChecks(await api.checkRouter(gateway.trim() || null)))}
        >
          <Icon name="refresh" /> {busy ? t("settings.routerChecking") : t("settings.routerCheck")}
        </button>
      </div>
      {error && <p className="error">{error}</p>}
      {checks && <CheckList checks={checks} />}
    </div>
  );
}

function Version({ version, updates }: { version: string; updates: boolean }) {
  const { t } = useTranslation();
  const [result, setResult] = useState<UpdateOutcome | null>(null);
  const { busy, error, run } = useAction();
  return (
    <>
      <div className="row">
        <span className="muted small">{t("settings.version", { version })}</span>
        {updates && (
          <button
            type="button"
            className="secondary"
            disabled={busy}
            onClick={() =>
              void run(async () => {
                setResult(null);
                setResult(await api.checkForUpdates());
              })
            }
          >
            {busy ? t("updates.checking") : t("updates.check")}
          </button>
        )}
        {result === "up_to_date" && <span className="ok-text small">{t("updates.upToDate")}</span>}
      </div>
      {error && <p className="error">{error}</p>}
    </>
  );
}

function Autostart({ initial }: { initial: boolean }) {
  const { t } = useTranslation();
  const [enabled, setEnabled] = useState(initial);
  const { error, run } = useAction();
  return (
    <>
      <label className="inline">
        <input
          type="checkbox"
          checked={enabled}
          onChange={(e) => {
            const value = e.target.checked;
            void run(async () => {
              await api.setAutostart(value);
              setEnabled(value);
            });
          }}
        />
        {t("settings.autostart")}
      </label>
      {error && <p className="error">{error}</p>}
    </>
  );
}

const SOURCES = ["all", "host", "server", "postgres", "livekit"] as const;

function Logs() {
  const { t } = useTranslation();
  const [lines, setLines] = useState<LogLine[]>([]);
  const [source, setSource] = useState<(typeof SOURCES)[number]>("all");
  const next = useRef(0);
  const box = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let stop = false;
    const poll = async () => {
      try {
        const fresh = await api.logs(next.current);
        if (!stop && fresh.length) {
          next.current = fresh[fresh.length - 1]!.seq + 1;
          setLines((old) => [...old, ...fresh].slice(-2000));
        }
      } catch {
        // Try again.
      }
    };
    void poll();
    const timer = window.setInterval(() => void poll(), 1500);
    return () => {
      stop = true;
      window.clearInterval(timer);
    };
  }, []);

  // Follow new lines (only the log box scrolls, not the page).
  useEffect(() => {
    const el = box.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [lines, source]);

  const shown = source === "all" ? lines : lines.filter((l) => l.source === source);
  return (
    <div className="stack">
      <div className="row">
        <select value={source} onChange={(e) => setSource(e.target.value as (typeof SOURCES)[number])}>
          {SOURCES.map((s) => (
            <option key={s} value={s}>
              {s === "all" ? t("logs.all") : s}
            </option>
          ))}
        </select>
        <div className="spacer" />
        <button type="button" className="secondary" onClick={() => void api.openLogsFolder()}>
          <Icon name="folder" /> {t("logs.openFolder")}
        </button>
      </div>
      <div className="logs" role="log" ref={box}>
        {shown.length === 0 && <p className="muted">{t("logs.empty")}</p>}
        {shown.map((l) => (
          <div key={l.seq} className={`log-line ${l.source}`}>
            <span className="log-source">{l.source}</span> {l.text}
          </div>
        ))}
      </div>
    </div>
  );
}
