import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import { checkScan, formatSafetyNumber, qrPayload, safetyNumber, verificationStatus } from "../../e2ee/safety";
import type { ChannelEntry } from "../../store/chat";
import { useChat } from "../../store/chat";
import { channelDeviceList, clearVerification, markVerified, useE2ee } from "../../store/e2ee";
import { Modal } from "../common";
import { useAction } from "../useAction";

/** Renders `text` as a QR code image (library loaded on demand). */
export function QrCode({ text, label }: { text: string; label: string }) {
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    let cancelled = false;
    void import("qrcode-generator").then(({ default: qrcode }) => {
      const qr = qrcode(0, "M");
      qr.addData(text);
      qr.make();
      if (!cancelled) setSrc(qr.createDataURL(4, 4));
    });
    return () => {
      cancelled = true;
    };
  }, [text]);
  return src ? <img className="qr" src={src} alt={label} width={200} height={200} /> : <div className="qr" />;
}

/** Camera view that reports the first QR code it sees. */
function QrScanner({ onScan, onError }: { onScan: (text: string) => void; onError: (message: string) => void }) {
  const { t } = useTranslation();
  const video = useRef<HTMLVideoElement>(null);
  const onScanRef = useRef(onScan);
  const onErrorRef = useRef(onError);
  useEffect(() => {
    onScanRef.current = onScan;
    onErrorRef.current = onError;
  });

  useEffect(() => {
    let stream: MediaStream | null = null;
    let timer: number | undefined;
    let stopped = false;
    const release = (media: MediaStream) => media.getTracks().forEach((track) => track.stop());
    // Started on its own so a stream that arrives after unmount, or after the
    // decoder failed to load, is still stopped.
    const camera = navigator.mediaDevices.getUserMedia({ video: { facingMode: "environment" } }).then((media) => {
      if (stopped) release(media);
      else stream = media;
      return media;
    });
    void (async () => {
      try {
        const [{ default: jsQR }, media] = await Promise.all([import("jsqr"), camera]);
        if (stopped || !video.current) {
          release(media);
          return;
        }
        video.current.srcObject = media;
        await video.current.play();
        const canvas = document.createElement("canvas");
        const ctx = canvas.getContext("2d", { willReadFrequently: true });
        const tick = () => {
          const v = video.current;
          if (stopped || !v || !ctx) return;
          if (v.videoWidth) {
            canvas.width = v.videoWidth;
            canvas.height = v.videoHeight;
            ctx.drawImage(v, 0, 0);
            const code = jsQR(ctx.getImageData(0, 0, canvas.width, canvas.height).data, canvas.width, canvas.height);
            if (code?.data) {
              onScanRef.current(code.data);
              return;
            }
          }
          timer = window.setTimeout(tick, 200);
        };
        tick();
      } catch {
        if (stream) release(stream);
        if (!stopped) onErrorRef.current(t("verify.cameraError"));
      }
    })();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      if (stream) release(stream);
    };
  }, [t]);

  return <video ref={video} className="qr-video" muted playsInline />;
}

/** Compares safety numbers with a contact and marks their devices verified. */
export function VerifyModal({
  channel,
  handle,
  name,
  onClose,
}: {
  channel: ChannelEntry;
  handle: string;
  name: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const me = useChat((s) => s.me?.handle);
  const keys = useE2ee((s) => s.channelKeys[channel.key]);
  const verified = useE2ee((s) => s.verified[handle]);
  // The number shown and the keys a verification acknowledges always come
  // from the same device lists.
  const [computed, setComputed] = useState<{ mine: string[]; theirs: string[]; digits: string } | null>(null);
  const [scanning, setScanning] = useState(false);
  const [result, setResult] = useState<string | null>(null);
  const { error, busy, run, setError } = useAction();

  // Fresh device lists, so both people compare the current state.
  useEffect(() => {
    void run(async () => void (await channelDeviceList(channel)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [channel.key]);

  const mine = me ? keys?.[me] : undefined;
  const theirs = keys?.[handle];
  useEffect(() => {
    if (!me || !mine?.length || !theirs?.length) return;
    let cancelled = false;
    void safetyNumber({ handle: me, keys: mine }, { handle, keys: theirs }).then(
      (digits) => !cancelled && setComputed({ mine, theirs, digits }),
    );
    return () => {
      cancelled = true;
    };
  }, [me, mine, handle, theirs]);
  // Nothing while the lists changed and the number is being recomputed.
  const current = computed && computed.mine === mine && computed.theirs === theirs ? computed : null;
  const digits = current?.digits ?? null;

  const status = theirs ? verificationStatus(verified, theirs) : "unverified";

  function onScan(text: string) {
    setScanning(false);
    if (!me || !current) return;
    const outcome = checkScan(text, me, handle, current.digits);
    if (outcome === "match") {
      void run(async () => {
        await markVerified(handle, current.theirs);
        setResult(t("verify.scanMatch", { name }));
      });
    } else {
      setError(t(`verify.scan_${outcome}`, { name }));
    }
  }

  return (
    <Modal title={t("verify.title", { name })} onClose={onClose}>
      <div className="stack">
        <p className="small">{t("verify.intro", { name })}</p>
        {!digits ? (
          <p className="muted">{theirs && !theirs.length ? t("verify.noDevices") : t("common.loading")}</p>
        ) : (
          <>
            <div className="safety-number" aria-label={t("verify.safetyNumber")}>
              {formatSafetyNumber(digits).map((group, i) => (
                <code key={i}>{group}</code>
              ))}
            </div>
            {scanning ? (
              <QrScanner onScan={onScan} onError={(m) => {
                  setScanning(false);
                  setError(m);
                }} />
            ) : (
              me && <QrCode text={qrPayload(me, handle, digits)} label={t("verify.qrLabel")} />
            )}
          </>
        )}
        <p className={`small verify-status ${status}`}>{t(`verify.status.${status}`, { name })}</p>
        {result && <p className="ok small">{result}</p>}
        {error && <p className="error">{error}</p>}
        <div className="actions">
          {status !== "unverified" && (
            <button type="button" className="secondary" disabled={busy} onClick={() => void run(() => clearVerification(handle))}>
              {t("verify.remove")}
            </button>
          )}
          {digits && (
            <button type="button" className="secondary" disabled={busy} onClick={() => setScanning((s) => !s)}>
              {scanning ? t("verify.stopScan") : t("verify.scan")}
            </button>
          )}
          {current && status !== "verified" && (
            <button type="button" disabled={busy} onClick={() => void run(() => markVerified(handle, current.theirs))}>
              {t("verify.markVerified")}
            </button>
          )}
        </div>
      </div>
    </Modal>
  );
}
