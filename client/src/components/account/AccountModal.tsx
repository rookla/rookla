import { useEffect, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";

import { changePassword, myReports, registrationInfo, updateMe, type Report } from "../../api/moderation";
import { useChat } from "../../store/chat";
import { useSession } from "../../store/session";
import type { ApiClient } from "../../api/client";
import { removeAvatar, setAvatar } from "../../api/files";
import type { DmPolicy, UpdateProfileRequest, User, UserProfile } from "../../api/types";
import {
  refreshNotificationPermission,
  setNotificationsEnabled,
  useNotifications,
} from "../../store/notifications";
import { setPreviewPrefs, usePreviewPrefs } from "../../store/previews";
import { setBlocked, setDmPolicy } from "../../store/privacy";
import { BIO_MAX, myProfile, updateMyProfile } from "../../store/profiles";
import { Avatar, Modal, onTabListKey } from "../common";
import { AvatarCropper } from "./AvatarCropper";
import { Appearance } from "./Appearance";
import { Decorations } from "./Decorations";
import { ProfileCard } from "../ProfileCard";
import { EncryptionSettings } from "../e2ee/EncryptionSettings";
import { MyData } from "./MyData";
import { TwoFactor } from "./TwoFactor";
import { MyFiles, StorageUsage } from "./MyFiles";
import { ReportList } from "../moderation/ReportList";
import { VoiceSettingsFields } from "../voice/Voice";
import { useAction } from "../useAction";
import { PushSettings } from "./PushSettings";
import { MyInvites } from "./MyInvites";
import { VersionInfo } from "./Version";
import { isAndroidApp } from "../../external";

export type AccountTab =
  | "profile"
  | "decorations"
  | "appearance"
  | "password"
  | "privacy"
  | "invites"
  | "notifications"
  | "voice"
  | "encryption"
  | "files"
  | "reports"
  | "data";

const DM_POLICIES: DmPolicy[] = ["everyone", "shared_guilds", "nobody"];

function Notifications() {
  const { t } = useTranslation();
  const { enabled, permission } = useNotifications();
  const { error, busy, run } = useAction();
  useEffect(refreshNotificationPermission, []);

  if (permission === "unsupported") return <p className="muted">{t("notifications.unsupported")}</p>;
  const active = enabled && permission === "granted";
  return (
    <div className="stack">
      <label className="check-row">
        <input
          type="checkbox"
          checked={enabled && permission !== "denied"}
          disabled={busy || permission === "denied"}
          onChange={(e) => void run(() => setNotificationsEnabled(e.target.checked))}
        />
        <span>{t("notifications.enable")}</span>
      </label>
      {permission === "denied" && <p className="error small">{t("notifications.denied")}</p>}
      <p className="muted small">{t("notifications.hint")}</p>
      {active && (
        <div>
          <button
            type="button"
            className="secondary"
            onClick={() => new Notification(t("notifications.testTitle"), { body: t("notifications.testBody") })}
          >
            {t("notifications.test")}
          </button>
        </div>
      )}
      {error && <p className="error small">{error}</p>}
    </div>
  );
}

function LinkPreviewSettings() {
  const { t } = useTranslation();
  const { enabled, encrypted } = usePreviewPrefs();
  return (
    <div className="stack">
      <h3 className="section-title">{t("previews.title")}</h3>
      <label className="check-row">
        <input type="checkbox" checked={enabled} onChange={(e) => setPreviewPrefs({ enabled: e.target.checked })} />
        <span>{t("previews.enable")}</span>
      </label>
      <label className="check-row">
        <input
          type="checkbox"
          checked={enabled && encrypted}
          disabled={!enabled}
          onChange={(e) => setPreviewPrefs({ encrypted: e.target.checked })}
        />
        <span>
          {t("previews.encrypted")}
          <span className="muted small"> — {t("previews.encryptedHint")}</span>
        </span>
      </label>
      <p className="muted small">{t("previews.hint")}</p>
    </div>
  );
}

function Privacy() {
  const { t } = useTranslation();
  const privacy = useChat((s) => s.privacy);
  const { error, busy, run } = useAction();

  if (!privacy) return <p className="muted">{t("common.loading")}</p>;
  return (
    <div className="stack">
      <fieldset className="choice-list" disabled={busy}>
        <legend>{t("privacy.dmPolicy")}</legend>
        {DM_POLICIES.map((policy) => (
          <label key={policy}>
            <input
              type="radio"
              name="dm-policy"
              checked={privacy.dm_policy === policy}
              onChange={() => void run(() => setDmPolicy(policy))}
            />
            <span>
              {t(`privacy.policy.${policy}`)}
              <span className="muted small"> — {t(`privacy.policyHint.${policy}`)}</span>
            </span>
          </label>
        ))}
      </fieldset>
      <p className="muted small">{t("privacy.policyNote")}</p>
      <h3 className="section-title">{t("privacy.blockedUsers")}</h3>
      {privacy.blocked.length === 0 ? (
        <p className="muted">{t("privacy.noneBlocked")}</p>
      ) : (
        <ul className="blocked-list">
          {privacy.blocked.map((handle) => (
            <li key={handle}>
              <code>{handle}</code>
              <button type="button" className="secondary small" disabled={busy} onClick={() => void run(() => setBlocked(handle, false))}>
                {t("privacy.unblock")}
              </button>
            </li>
          ))}
        </ul>
      )}
      <p className="muted small">{t("privacy.blockNote")}</p>
      <LinkPreviewSettings />
      {error && <p className="error">{error}</p>}
    </div>
  );
}

/** Client of the home server, where the account lives. */
function useHomeApi(): ApiClient {
  const api = useSession((s) => s.api);
  if (!api) throw new Error("not logged in");
  return api;
}

const AVATAR_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];

function AvatarEditor() {
  const { t } = useTranslation();
  const api = useHomeApi();
  const me = useChat((s) => s.me);
  const input = useRef<HTMLInputElement>(null);
  const { error, busy, run, setError } = useAction();
  const [picked, setPicked] = useState<File | null>(null);
  const [dragging, setDragging] = useState(false);

  const apply = (user: User) =>
    useChat.setState((s) => ({
      me: user,
      meByServer: s.homeServer ? { ...s.meByServer, [s.homeServer]: user } : s.meByServer,
    }));

  const pick = (file: File | undefined) => {
    if (!file) return;
    if (!AVATAR_TYPES.includes(file.type)) {
      setError(t("account.avatarWrongType"));
      return;
    }
    setError(null);
    setPicked(file);
  };

  if (!me) return null;
  return (
    <div
      className={dragging ? "avatar-editor dragging" : "avatar-editor"}
      onDragOver={(e) => {
        if (!e.dataTransfer.types.includes("Files")) return;
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setDragging(false);
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDragging(false);
        pick(e.dataTransfer.files[0]);
      }}
    >
      <button
        type="button"
        className="avatar-pick"
        disabled={busy}
        onClick={() => input.current?.click()}
        aria-label={t("account.avatarChange")}
      >
        <Avatar name={me.display_name} user={me} size={64} />
      </button>
      <div className="stack">
        <div className="actions start">
          <button type="button" className="secondary" disabled={busy} onClick={() => input.current?.click()}>
            {t("account.avatarChange")}
          </button>
          {me.avatar && (
            <button type="button" className="secondary" disabled={busy} onClick={() => void run(async () => apply(await removeAvatar(api)))}>
              {t("account.avatarRemove")}
            </button>
          )}
        </div>
        <p className="muted small">{t("account.avatarHint")}</p>
        {error && <p className="error small">{error}</p>}
      </div>
      <input
        ref={input}
        type="file"
        accept={AVATAR_TYPES.join(",")}
        hidden
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          pick(file);
        }}
      />
      {picked && (
        <AvatarCropper
          file={picked}
          onCancel={() => setPicked(null)}
          onSave={(image) => {
            setPicked(null);
            void run(async () => apply(await setAvatar(api, image)));
          }}
        />
      )}
    </div>
  );
}

/** A colour that can be left at the default (empty = default). */
function ColorField({ label, value, onChange }: { label: string; value: string; onChange: (v: string) => void }) {
  const { t } = useTranslation();
  return (
    <div className="profile-color">
      <span>{label}</span>
      <input type="color" value={value || "#ffc53d"} aria-label={label} onChange={(e) => onChange(e.target.value)} />
      {value ? (
        <button type="button" className="link-button small" onClick={() => onChange("")}>
          {t("profile.resetColor")}
        </button>
      ) : (
        <span className="muted small">{t("profile.defaultColor")}</span>
      )}
    </div>
  );
}

function Profile() {
  const { t } = useTranslation();
  const api = useHomeApi();
  const me = useChat((s) => s.me);
  const [name, setName] = useState(me?.display_name ?? "");
  const [saved, setSaved] = useState<UserProfile | null>(null);
  const [draft, setDraft] = useState<UserProfile>({ bio: "" });
  const [done, setDone] = useState(false);
  const { error, busy, run } = useAction();

  useEffect(() => {
    void run(async () => {
      const profile = await myProfile();
      setSaved(profile);
      setDraft(profile);
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const trimmed = name.trim();
  const nameChanged = trimmed !== me?.display_name;
  const patch: UpdateProfileRequest = {};
  if (saved) {
    if (draft.bio.trim() !== saved.bio) patch.bio = draft.bio;
    if ((draft.accent_color ?? "") !== (saved.accent_color ?? "")) patch.accent_color = draft.accent_color ?? "";
    if ((draft.banner_color ?? "") !== (saved.banner_color ?? "")) patch.banner_color = draft.banner_color ?? "";
  }
  const profileChanged = Object.keys(patch).length > 0;

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    setDone(false);
    void run(async () => {
      if (nameChanged) {
        const user = await updateMe(api, trimmed);
        useChat.setState((s) => ({
          me: user,
          meByServer: s.homeServer ? { ...s.meByServer, [s.homeServer]: user } : s.meByServer,
        }));
      }
      if (profileChanged && me) {
        const profile = await updateMyProfile(me.handle, patch);
        setSaved(profile);
        setDraft(profile);
      }
      setDone(true);
    });
  };

  if (!me) return null;
  return (
    <form className="stack" onSubmit={onSubmit}>
      <AvatarEditor />
      <StorageUsage api={api} />
      <div className="profile-editor">
        <div className="stack">
          <label>
            {t("account.displayName")}
            <input value={name} required maxLength={64} onChange={(e) => setName(e.target.value)} />
          </label>
          <label>
            {t("profile.about")}
            <textarea
              rows={5}
              value={draft.bio}
              maxLength={BIO_MAX}
              placeholder={t("profile.bioPlaceholder")}
              disabled={!saved}
              onChange={(e) => setDraft({ ...draft, bio: e.target.value })}
            />
            <span className="muted small">
              {t("profile.bioHint", { count: BIO_MAX - [...draft.bio].length })}
            </span>
          </label>
          <ColorField
            label={t("profile.bannerColor")}
            value={draft.banner_color ?? ""}
            onChange={(v) => setDraft({ ...draft, banner_color: v || undefined })}
          />
          <ColorField
            label={t("profile.accentColor")}
            value={draft.accent_color ?? ""}
            onChange={(v) => setDraft({ ...draft, accent_color: v || undefined })}
          />
        </div>
        <div className="stack">
          <span className="muted small">{t("profile.preview")}</span>
          <ProfileCard user={{ ...me, display_name: trimmed || me.display_name }} profile={saved ? draft : undefined} />
        </div>
      </div>
      <p className="muted small">{t("profile.visibility")}</p>
      {error && <p className="error">{error}</p>}
      {done && <p className="ok small">{t("account.saved")}</p>}
      <div className="actions">
        <button type="submit" disabled={busy || !trimmed || (!nameChanged && !profileChanged)}>
          {t("common.save")}
        </button>
      </div>
    </form>
  );
}

function Password() {
  const { t } = useTranslation();
  const api = useHomeApi();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  const [saved, setSaved] = useState(false);
  const { error, busy, run, setError } = useAction();

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    setSaved(false);
    if (next !== confirm) {
      setError(t("account.mismatch"));
      return;
    }
    void run(async () => {
      await changePassword(api, current, next);
      setCurrent("");
      setNext("");
      setConfirm("");
      setSaved(true);
    });
  };

  return (
    <form className="stack" onSubmit={onSubmit}>
      <label>
        {t("account.currentPassword")}
        <input type="password" required value={current} autoComplete="current-password" onChange={(e) => setCurrent(e.target.value)} />
      </label>
      <label>
        {t("account.newPassword")}
        <input type="password" required minLength={8} maxLength={256} value={next} autoComplete="new-password" onChange={(e) => setNext(e.target.value)} />
      </label>
      <label>
        {t("account.confirmPassword")}
        <input type="password" required value={confirm} autoComplete="new-password" onChange={(e) => setConfirm(e.target.value)} />
      </label>
      <p className="muted small">{t("account.passwordHint")}</p>
      {error && <p className="error">{error}</p>}
      {saved && <p className="ok small">{t("account.passwordChanged")}</p>}
      <div className="actions">
        <button type="submit" disabled={busy}>
          {t("account.changePassword")}
        </button>
      </div>
    </form>
  );
}

function Security() {
  const api = useHomeApi();
  return (
    <div className="stack">
      <Password />
      <TwoFactor api={api} />
    </div>
  );
}

function MyReports() {
  const { t } = useTranslation();
  const api = useHomeApi();
  const [reports, setReports] = useState<Report[] | null>(null);
  const { error, run } = useAction();

  useEffect(() => {
    void run(async () => setReports(await myReports(api)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  if (error) return <p className="error">{error}</p>;
  if (reports === null) return <p className="muted">{t("common.loading")}</p>;
  return <ReportList reports={reports} />;
}

export function AccountModal({ onClose, initialTab = "profile" }: { onClose: () => void; initialTab?: AccountTab }) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<AccountTab>(initialTab);
  const api = useHomeApi();
  const [memberInvites, setMemberInvites] = useState(false);
  useEffect(() => {
    let live = true;
    registrationInfo(api).then(
      (info) => live && setMemberInvites(info.mode === "invite" && !!info.member_invites),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [api]);
  const tabs: AccountTab[] = [
    "profile",
    "decorations",
    "appearance",
    "password",
    "privacy",
    ...(memberInvites ? (["invites"] as const) : []),
    "notifications",
    "voice",
    "encryption",
    "files",
    "reports",
    "data",
  ];
  return (
    <Modal title={t("account.title")} onClose={onClose} wide className="settings-modal">
      <div className="settings-layout">
        <div className="settings-side">
          <nav className="settings-nav" role="tablist" aria-orientation="vertical" onKeyDown={onTabListKey}>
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
                {t(`account.tabs.${id}`)}
              </button>
            ))}
          </nav>
          <VersionInfo />
        </div>
        <div className="stack settings-content">
          {tab === "profile" && <Profile />}
          {tab === "decorations" && <Decorations api={api} />}
          {tab === "appearance" && <Appearance />}
          {tab === "password" && <Security />}
          {tab === "privacy" && <Privacy />}
          {tab === "invites" && <MyInvites api={api} />}
          {tab === "notifications" && (
            <>
              {isAndroidApp() && <PushSettings />}
              <Notifications />
            </>
          )}
          {tab === "voice" && (
            <div className="stack">
              <VoiceSettingsFields />
            </div>
          )}
          {tab === "encryption" && <EncryptionSettings />}
          {tab === "files" && <MyFiles />}
          {tab === "reports" && <MyReports />}
          {tab === "data" && <MyData />}
        </div>
      </div>
    </Modal>
  );
}
