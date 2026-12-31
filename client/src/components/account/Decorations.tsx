// Account → Decorations: what I wear, the server's gallery, my own uploads
// and, for reviewers, the submissions and reports.

import { useCallback, useEffect, useMemo, useState, type FormEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

import {
  addDecorationReviewer,
  decorationGallery,
  decorationReviewers,
  decorationReviews,
  DECORATION_PAGE,
  deleteDecoration,
  dismissDecorationReports,
  myDecorations,
  removeDecorationImage,
  removeDecorationReviewer,
  reviewDecoration,
  submitDecoration,
  wearDecorations,
  withdrawDecoration,
} from "../../api/decorations";
import { uploadDecoration } from "../../api/files";
import type { ApiClient } from "../../api/client";
import type { Decoration, DecorationKind, DecorationReviewQueue, MyDecorations, User, UserProfile } from "../../api/types";
import { isAndroidApp } from "../../external";
import { useChat } from "../../store/chat";
import {
  svgBlob,
  TEMPLATE_AREAS,
  templatePng,
  templateSize,
  templateSvg,
  type TemplateLabels,
} from "../../store/decorationTemplates";
import {
  blobIsAnimated,
  DECORATION_MAX_BYTES,
  renderDecoration,
  setHideDecorations,
  useDecorationPrefs,
} from "../../store/decorations";
import { formatSize, saveBlob } from "../../store/files";
import { applyMe, myProfile, rememberProfile } from "../../store/profiles";
import { Avatar, onTabListKey } from "../common";
import { DecorationPicture, Nameplate } from "../Decor";
import { confirmDialog } from "../dialogs";
import { ReviewBadge } from "../ReviewBadge";
import { useDecorationReviews } from "../../store/reviews";
import { ProfileCard } from "../ProfileCard";
import { ReportDecoration } from "../ReportDecoration";
import { useAction } from "../useAction";

const KINDS: DecorationKind[] = ["frame", "nameplate", "banner"];
const IMAGE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const NAME_MAX = 40;

/** What a decoration looks like on me. */
function Preview({ kind, hash, me }: { kind: DecorationKind; hash: string; me: User }) {
  if (kind === "banner") return <DecorationPicture hash={hash} className="decoration-banner" />;
  if (kind === "frame") return <Avatar name={me.display_name} user={{ ...me, frame: hash }} size={72} />;
  return (
    <div className="decoration-row has-nameplate">
      <Nameplate user={{ handle: me.handle, nameplate: hash }} />
      <Avatar name={me.display_name} user={{ ...me, frame: undefined }} size={28} />
      <span className="user-name">{me.display_name}</span>
    </div>
  );
}

function useDecorationName() {
  const { t } = useTranslation();
  return (d: { name?: string; builtin?: string }) =>
    d.builtin ? t(`decorations.builtin.${d.builtin}`, { defaultValue: d.name }) : (d.name ?? t("decorations.unnamed"));
}

function Tile({ decoration, me, note, children }: { decoration: Decoration; me: User; note?: ReactNode; children: ReactNode }) {
  const { t } = useTranslation();
  const name = useDecorationName();
  return (
    <li className={`decoration-tile tile-${decoration.kind}`}>
      <div className="decoration-preview">
        <Preview kind={decoration.kind} hash={decoration.hash} me={me} />
      </div>
      <div className="decoration-name">{name(decoration)}</div>
      <div className="muted small">
        {decoration.creator
          ? t("decorations.by", { name: decoration.creator.display_name })
          : t("decorations.byServer")}
      </div>
      {note}
      <div className="decoration-actions">{children}</div>
    </li>
  );
}

type Worn = Partial<Record<DecorationKind, string>>;

interface TabProps {
  api: ApiClient;
  me: User;
  worn: Worn;
  /** Puts something on, or takes it off (empty string). */
  wear: (change: Worn) => Promise<void>;
}

function WearButton({ decoration, worn, wear }: { decoration: Decoration } & Pick<TabProps, "worn" | "wear">) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const on = worn[decoration.kind] === decoration.hash;
  return (
    <button
      type="button"
      className={on ? "secondary" : undefined}
      disabled={busy}
      onClick={() => {
        setBusy(true);
        void wear({ [decoration.kind]: on ? "" : decoration.hash }).finally(() => setBusy(false));
      }}
    >
      {t(on ? "decorations.takeOff" : "decorations.wear")}
    </button>
  );
}

function KindPicker({ kind, onChange }: { kind: DecorationKind; onChange: (kind: DecorationKind) => void }) {
  const { t } = useTranslation();
  return (
    <div className="segmented" role="group" aria-label={t("decorations.kind")}>
      {KINDS.map((k) => (
        <button key={k} type="button" aria-pressed={k === kind} className={k === kind ? "" : "secondary"} onClick={() => onChange(k)}>
          {t(`decorations.kinds.${k}`)}
        </button>
      ))}
    </div>
  );
}

function Gallery({ api, me, worn, wear }: TabProps) {
  const { t } = useTranslation();
  const [kind, setKind] = useState<DecorationKind>("frame");
  const [query, setQuery] = useState("");
  const [search, setSearch] = useState("");
  // Kept with what was asked for, so an old answer isn't shown for a new choice.
  const [found, setFound] = useState<{ key: string; items: Decoration[]; more: boolean } | null>(null);
  const key = `${kind}|${search}`;
  const items = found?.key === key ? found.items : null;
  const { error, busy, run } = useAction();
  // The server knows only the English names of the built-in ones.
  const builtin = useMemo(() => {
    const names = t("decorations.builtin", { returnObjects: true }) as Record<string, string>;
    const wanted = search.toLowerCase();
    return wanted ? Object.keys(names).filter((id) => names[id]!.toLowerCase().includes(wanted)) : [];
  }, [t, search]);

  useEffect(() => {
    let live = true;
    void run(async () => {
      const page = await decorationGallery(api, kind, search, builtin);
      if (live) setFound({ key: `${kind}|${search}`, items: page, more: page.length === DECORATION_PAGE });
    });
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, kind, search, builtin]);

  return (
    <div className="stack">
      <KindPicker kind={kind} onChange={setKind} />
      <form
        className="invite-code"
        onSubmit={(e) => {
          e.preventDefault();
          setSearch(query.trim());
        }}
      >
        <input
          type="search"
          value={query}
          placeholder={t("decorations.search")}
          aria-label={t("decorations.search")}
          onChange={(e) => setQuery(e.target.value)}
        />
        <button type="submit" disabled={busy}>
          {t("admin.search")}
        </button>
      </form>
      {error && <p className="error">{error}</p>}
      {items === null && !error && <p className="muted">{t("common.loading")}</p>}
      {items?.length === 0 && <p className="muted">{t("decorations.galleryEmpty")}</p>}
      <ul className="decoration-grid">
        {items?.map((d) => (
          <Tile key={d.id} decoration={d} me={me}>
            <WearButton decoration={d} worn={worn} wear={wear} />
            {d.creator && d.creator.handle !== me.handle && <ReportDecoration hash={d.hash} label={t("decorations.report")} />}
          </Tile>
        ))}
      </ul>
      {items && found?.more && (
        <button
          type="button"
          className="secondary"
          disabled={busy}
          onClick={() =>
            void run(async () => {
              const page = await decorationGallery(api, kind, search, builtin, items.at(-1)?.id);
              setFound((f) => (f?.key === key ? { key, items: [...f.items, ...page], more: page.length === DECORATION_PAGE } : f));
            })
          }
        >
          {t("admin.more")}
        </button>
      )}
    </div>
  );
}

/** The areas of a kind over the picked image, their legend and the templates to download. */
function Template({ kind, me, image }: { kind: DecorationKind; me: User; image: string | null }) {
  const { t } = useTranslation();
  const [areas, setAreas] = useState(true);
  const overlay = useMemo(() => `data:image/svg+xml,${encodeURIComponent(templateSvg(kind, null))}`, [kind]);
  const { error, busy, run } = useAction();
  const { width, height } = templateSize(kind);
  const labels: TemplateLabels = {
    area: (area) => t(`decorations.template.areas.${kind}.${area}`),
    guides: t("decorations.template.guidesLayer"),
    art: t("decorations.template.artLayer"),
  };
  const save = (format: "png" | "svg") =>
    void run(async () => {
      const blob = format === "png" ? await templatePng(kind, labels) : svgBlob(templateSvg(kind, labels));
      saveBlob(blob, `rookla-${kind}-template.${format}`);
    });

  return (
    <div className="decoration-template">
      <div className={`template-stage stage-${kind}`}>
        {kind === "frame" && <Avatar name={me.display_name} user={{ ...me, frame: undefined }} size={200} />}
        {image && <img src={image} alt={t("profile.preview")} />}
        {(areas || !image) && <img src={overlay} alt="" />}
      </div>
      <div className="stack">
        <ul className="template-legend small">
          {Object.entries(TEMPLATE_AREAS[kind]).map(([area, tone]) => (
            <li key={area}>
              <span className={`template-swatch area-${tone}`} aria-hidden="true" />
              {t(`decorations.template.areas.${kind}.${area}`)}
            </li>
          ))}
        </ul>
        {image && (
          <label className="check-row">
            <input type="checkbox" checked={areas} onChange={(e) => setAreas(e.target.checked)} />
            {t("decorations.template.show")}
          </label>
        )}
        {/* The Android web view can't save files. */}
        {!isAndroidApp() && (
          <>
            <div className="segmented">
              <button type="button" className="secondary" disabled={busy} onClick={() => save("png")}>
                {t("decorations.template.png")}
              </button>
              <button type="button" className="secondary" disabled={busy} onClick={() => save("svg")}>
                {t("decorations.template.svg")}
              </button>
            </div>
            <p className="muted small">{t("decorations.template.hint", { width, height })}</p>
          </>
        )}
        {error && <p className="error small">{error}</p>}
      </div>
    </div>
  );
}

/** Picks an image, fits it to its kind and uploads it. */
function UploadForm({ api, me, onUploaded }: { api: ApiClient; me: User; onUploaded: () => void }) {
  const { t } = useTranslation();
  const [kind, setKind] = useState<DecorationKind>("frame");
  const [name, setName] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const [animated, setAnimated] = useState(false);
  const [adjust, setAdjust] = useState(0.5);
  const [uploads, setUploads] = useState(0);
  const [prepared, setPrepared] = useState<{ blob: Blob; file: File; kind: DecorationKind; adjust: number } | null>(null);
  const { error, busy, run, setError } = useAction();

  // What will be uploaded: animated files as they are, others drawn to size.
  useEffect(() => {
    if (!file) return;
    let live = true;
    const prepare = async () => {
      const moving = await blobIsAnimated(file);
      const blob = moving ? file : await renderDecoration(file, kind, adjust);
      if (!live) return;
      setAnimated(moving);
      setPrepared({ blob, file, kind, adjust });
    };
    prepare().catch(() => live && setError(t("errors.invalid_image")));
    return () => {
      live = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [file, kind, adjust]);

  // Shown while the slider moves, but only uploaded once it is up to date.
  const result = prepared && prepared.file === file && prepared.kind === kind ? prepared.blob : null;
  const ready = !!result && prepared?.adjust === adjust;
  const url = useMemo(() => (result ? URL.createObjectURL(result) : null), [result]);
  useEffect(
    () => () => {
      if (url) URL.revokeObjectURL(url);
    },
    [url],
  );

  const max = DECORATION_MAX_BYTES[kind];
  const tooLarge = !!result && result.size > max;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!result || !ready) return;
    void run(async () => {
      await uploadDecoration(api, kind, name.trim(), result);
      setFile(null);
      setPrepared(null);
      setName("");
      setAdjust(0.5);
      setUploads((n) => n + 1);
      onUploaded();
    });
  };

  return (
    <form className="stack decoration-upload" onSubmit={submit}>
      <h3 className="section-title">{t("decorations.upload")}</h3>
      <KindPicker kind={kind} onChange={setKind} />
      <p className="muted small">{t(`decorations.hints.${kind}`)}</p>
      <Template kind={kind} me={me} image={url} />
      <label>
        {t("decorations.image")}
        <input
          // A new element after each upload, so the old file name goes away.
          key={uploads}
          type="file"
          accept={IMAGE_TYPES.join(",")}
          onChange={(e) => {
            const picked = e.target.files?.[0];
            if (!picked) return;
            if (!IMAGE_TYPES.includes(picked.type)) return setError(t("errors.invalid_image"));
            setError(null);
            setFile(picked);
            setName((n) => n || picked.name.replace(/\.[^.]+$/, "").slice(0, NAME_MAX));
          }}
        />
      </label>
      {file && (
        <>
          {url && kind === "nameplate" && (
            <div className="decoration-row has-nameplate local-nameplate">
              <span className="decor nameplate" aria-hidden="true">
                <img src={url} alt="" />
              </span>
              <Avatar name={me.display_name} user={{ ...me, frame: undefined }} size={28} />
              <span className="user-name">{me.display_name}</span>
            </div>
          )}
          {animated ? (
            <p className="muted small">{t("decorations.animatedHint")}</p>
          ) : (
            <label className="field-row">
              <span>{t(kind === "frame" ? "decorations.size" : "decorations.position")}</span>
              <input type="range" min={0} max={1} step={0.01} value={adjust} onChange={(e) => setAdjust(Number(e.target.value))} />
            </label>
          )}
          <label>
            {t("decorations.name")}
            <input value={name} required maxLength={NAME_MAX} onChange={(e) => setName(e.target.value)} />
          </label>
        </>
      )}
      {tooLarge && <p className="error small">{t("decorations.tooLarge", { max: formatSize(max) })}</p>}
      {error && <p className="error small">{error}</p>}
      <div className="actions">
        <button type="submit" disabled={busy || !ready || tooLarge || !name.trim()}>
          {t("decorations.uploadButton")}
        </button>
      </div>
    </form>
  );
}

function Mine({ api, me, worn, wear, mine, reload }: TabProps & { mine: MyDecorations; reload: () => Promise<void> }) {
  const { t } = useTranslation();
  const name = useDecorationName();
  const { error, busy, run } = useAction();
  const change = (action: () => Promise<unknown>) =>
    void run(async () => {
      await action();
      await reload();
    });

  return (
    <div className="stack">
      <UploadForm api={api} me={me} onUploaded={() => void run(reload)} />
      <h3 className="section-title">{t("decorations.mine")}</h3>
      <p className="muted small">{t("decorations.shareHint")}</p>
      {error && <p className="error">{error}</p>}
      {mine.items.length === 0 && <p className="muted">{t("decorations.mineEmpty")}</p>}
      <ul className="decoration-grid">
        {mine.items.map((d) => {
          const shared = d.status === "pending" || d.status === "published";
          return (
            <Tile
              key={d.id}
              decoration={d}
              me={me}
              note={
                <div className="small">
                  <span className={d.status === "rejected" ? "error" : "muted"}>{t(`decorations.status.${d.status}`)}</span>
                  {d.status === "published" && <span className="muted"> · {t("decorations.users", { count: d.users })}</span>}
                  {d.review_note && <div className="muted">{t("decorations.reviewNote", { note: d.review_note })}</div>}
                </div>
              }
            >
              <WearButton decoration={d} worn={worn} wear={wear} />
              <button
                type="button"
                className="secondary"
                disabled={busy}
                onClick={() => change(() => (shared ? withdrawDecoration(api, d.id) : submitDecoration(api, d.id)))}
              >
                {t(shared ? "decorations.withdraw" : "decorations.share")}
              </button>
              <button
                type="button"
                className="link-button small"
                disabled={busy}
                onClick={() =>
                  change(async () => {
                    const ok = await confirmDialog({
                      title: t("decorations.deleteTitle"),
                      message: t("decorations.deleteConfirm", { name: name(d) }),
                      confirmLabel: t("decorations.delete"),
                      danger: true,
                    });
                    if (ok) await deleteDecoration(api, d.id);
                  })
                }
              >
                {t("decorations.delete")}
              </button>
            </Tile>
          );
        })}
      </ul>
    </div>
  );
}

/** Operators appoint who else reviews. */
function Reviewers({ api }: { api: ApiClient }) {
  const { t } = useTranslation();
  const [list, setList] = useState<User[]>([]);
  const [username, setUsername] = useState("");
  const { error, busy, run } = useAction();
  const load = async () => setList(await decorationReviewers(api));
  useEffect(() => {
    void run(load);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);
  const local = (handle: string) => handle.slice(1, handle.indexOf(":"));

  return (
    <div className="stack">
      <h3 className="section-title">{t("decorations.reviewers")}</h3>
      <p className="muted small">{t("decorations.reviewersHint")}</p>
      <ul className="member-admin">
        {list.map((u) => (
          <li key={u.id}>
            <Avatar name={u.display_name} user={u} size={32} />
            <div className="member-admin-body">
              <div className="user-name">{u.display_name}</div>
              <div className="muted small">{u.handle}</div>
            </div>
            <button
              type="button"
              className="secondary"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await removeDecorationReviewer(api, local(u.handle));
                  await load();
                })
              }
            >
              {t("decorations.removeReviewer")}
            </button>
          </li>
        ))}
      </ul>
      <form
        className="invite-code"
        onSubmit={(e) => {
          e.preventDefault();
          void run(async () => {
            // "@name:server" works too; reviewers are always from here.
            await addDecorationReviewer(api, username.trim().replace(/^@/, "").split(":")[0] ?? "");
            setUsername("");
            await load();
          });
        }}
      >
        <input
          value={username}
          required
          placeholder={t("decorations.reviewerName")}
          aria-label={t("decorations.reviewerName")}
          onChange={(e) => setUsername(e.target.value)}
        />
        <button type="submit" disabled={busy || !username.trim()}>
          {t("decorations.addReviewer")}
        </button>
      </form>
      {error && <p className="error small">{error}</p>}
    </div>
  );
}

function Review({ api, me, admin, onChanged }: { api: ApiClient; me: User; admin: boolean; onChanged: () => Promise<void> }) {
  const { t } = useTranslation();
  const name = useDecorationName();
  const [queue, setQueue] = useState<DecorationReviewQueue | null>(null);
  const [rejecting, setRejecting] = useState<{ id: string; note: string } | null>(null);
  const { error, busy, run } = useAction();

  useEffect(() => {
    void run(async () => setQueue(await decorationReviews(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  const act = (action: () => Promise<unknown>) =>
    void run(async () => {
      await action();
      setRejecting(null);
      setQueue(await decorationReviews(api));
      await onChanged();
    });

  return (
    <div className="stack">
      {error && <p className="error">{error}</p>}
      {!queue && !error && <p className="muted">{t("common.loading")}</p>}
      {queue && (
        <>
          <h3 className="section-title">{t("decorations.pending")}</h3>
          {queue.pending.length === 0 && <p className="muted">{t("decorations.pendingEmpty")}</p>}
          <ul className="decoration-grid">
            {queue.pending.map((d) => (
              <Tile key={d.id} decoration={d} me={me}>
                {d.creator?.handle === me.handle && !admin ? (
                  <span className="muted small">{t("errors.own_decoration")}</span>
                ) : rejecting?.id === d.id ? (
                  <form
                    className="stack"
                    onSubmit={(e) => {
                      e.preventDefault();
                      act(() => reviewDecoration(api, d.id, false, rejecting.note.trim() || undefined));
                    }}
                  >
                    <input
                      value={rejecting.note}
                      maxLength={512}
                      autoFocus
                      placeholder={t("decorations.rejectReason")}
                      aria-label={t("decorations.rejectReason")}
                      onChange={(e) => setRejecting({ id: d.id, note: e.target.value })}
                    />
                    <button type="submit" className="danger" disabled={busy}>
                      {t("decorations.reject")}
                    </button>
                    <button type="button" className="secondary" onClick={() => setRejecting(null)}>
                      {t("common.cancel")}
                    </button>
                  </form>
                ) : (
                  <>
                    <button type="button" disabled={busy} onClick={() => act(() => reviewDecoration(api, d.id, true))}>
                      {t("decorations.approve")}
                    </button>
                    <button type="button" className="secondary" disabled={busy} onClick={() => setRejecting({ id: d.id, note: "" })}>
                      {t("decorations.reject")}
                    </button>
                  </>
                )}
              </Tile>
            ))}
          </ul>
          <h3 className="section-title">{t("decorations.reported")}</h3>
          {queue.reported.length === 0 && <p className="muted">{t("decorations.reportedEmpty")}</p>}
          <ul className="decoration-grid">
            {queue.reported.map((r) => (
              <li key={r.hash} className={`decoration-tile tile-${r.kind}`}>
                <div className="decoration-preview">
                  <Preview kind={r.kind} hash={r.hash} me={me} />
                </div>
                <div className="decoration-name">{name(r)}</div>
                <div className="muted small">
                  {r.creator && `${t("decorations.by", { name: r.creator.display_name })} · `}
                  {t("decorations.users", { count: r.users })}
                </div>
                {r.reasons.map((reason, i) => (
                  <blockquote key={i} className="small decoration-reason">
                    {reason}
                  </blockquote>
                ))}
                <div className="decoration-actions">
                  <button
                    type="button"
                    className="danger"
                    disabled={busy}
                    onClick={() =>
                      void confirmDialog({
                        title: t("decorations.removeTitle"),
                        message: t("decorations.removeConfirm", { count: r.users }),
                        confirmLabel: t("decorations.remove"),
                        danger: true,
                      }).then((ok) => ok && act(() => removeDecorationImage(api, r.hash)))
                    }
                  >
                    {t("decorations.remove")}
                  </button>
                  <button type="button" className="secondary" disabled={busy} onClick={() => act(() => dismissDecorationReports(api, r.hash))}>
                    {t("decorations.dismiss")}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </>
      )}
      {admin && <Reviewers api={api} />}
    </div>
  );
}

/** What I wear now, with buttons to take each part off. */
function Look({ me, profile, worn, wear }: Omit<TabProps, "api"> & { profile: UserProfile | null }) {
  const { t } = useTranslation();
  const on = KINDS.filter((k) => worn[k]);
  return (
    <div className="decoration-look">
      <ProfileCard user={me} profile={profile ? { ...profile, bio: "" } : undefined} />
      <div className="stack">
        <div className="decoration-row has-nameplate">
          <Nameplate user={me} />
          <Avatar name={me.display_name} user={me} size={28} />
          <span className="user-name">{me.display_name}</span>
        </div>
        {on.length === 0 && <p className="muted small">{t("decorations.nothingOn")}</p>}
        {on.map((k) => (
          <div key={k} className="decoration-slot">
            <span>{t(`decorations.kinds.${k}`)}</span>
            <button type="button" className="link-button small" onClick={() => void wear({ [k]: "" })}>
              {t("decorations.takeOff")}
            </button>
          </div>
        ))}
      </div>
    </div>
  );
}

type SubTab = "gallery" | "mine" | "review";

export function Decorations({ api }: { api: ApiClient }) {
  const { t } = useTranslation();
  const me = useChat((s) => s.me);
  const hideOthers = useDecorationPrefs((s) => s.hideOthers);
  const [tab, setTab] = useState<SubTab>("gallery");
  const reviews = useDecorationReviews();
  const [mine, setMine] = useState<MyDecorations | null>(null);
  const [profile, setProfile] = useState<UserProfile | null>(null);
  const { error, run } = useAction();

  const reload = useCallback(async () => setMine(await myDecorations(api)), [api]);
  useEffect(() => {
    void run(async () => {
      const [, own] = await Promise.all([reload(), myProfile()]);
      setProfile(own);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reload]);

  if (!me) return null;
  const worn: Worn = { frame: me.frame, nameplate: me.nameplate, banner: profile?.banner };
  const wear = async (change: Worn) => {
    await run(async () => {
      const result = await wearDecorations(api, change);
      setProfile(result.profile);
      rememberProfile(result.user.handle, result.profile);
      applyMe(api, result.user);
    });
  };
  const tabs: SubTab[] = mine?.can_review ? ["gallery", "mine", "review"] : ["gallery", "mine"];
  const shared = { api, me, worn, wear };

  return (
    <div className="stack">
      <Look me={me} profile={profile} worn={worn} wear={wear} />
      {error && <p className="error">{error}</p>}
      <div className="tabs" role="tablist" onKeyDown={onTabListKey}>
        {tabs.map((id) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            tabIndex={tab === id ? 0 : -1}
            className={tab === id ? "active" : ""}
            onClick={() => setTab(id)}
          >
            {t(`decorations.tabs.${id}`)}
            {id === "review" && <ReviewBadge count={reviews} />}
          </button>
        ))}
      </div>
      {tab === "gallery" && <Gallery {...shared} />}
      {tab === "mine" && (mine ? <Mine {...shared} mine={mine} reload={reload} /> : <p className="muted">{t("common.loading")}</p>)}
      {tab === "review" && mine && <Review api={api} me={me} admin={mine.can_manage_reviewers} onChanged={reload} />}
      <label className="check-row">
        <input type="checkbox" checked={hideOthers} onChange={(e) => setHideDecorations(e.target.checked)} />
        <span>
          {t("decorations.hideOthers")}
          <span className="muted small"> — {t("decorations.hideOthersHint")}</span>
        </span>
      </label>
    </div>
  );
}
