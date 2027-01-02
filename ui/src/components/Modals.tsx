import React, { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../api";
import type {
  AdminMessage,
  AliasCheckResult,
  AppSettings,
  CaptivePortalStatus,
  CaptivePortalView,
  ConnectErrorPayload,
  IdentityView,
  IncomingRequestPayload,
  InstallOptions,
  InstallStatus,
  LookMode,
  NetworkDiagnosticsReport,
  QualityPreset,
  SavedDevice,
  ThemeMode,
  TrustedPeer,
  UpdateInfo,
} from "../types";
import { dict } from "../i18n";
import { LOOK_CATALOG, THEME_CATALOG } from "../themes";
import {
  IconCopy,
  IconLogo,
  IconMonitor,
  IconRefresh,
  IconSettings,
  IconShield,
  IconTrash,
  IconWifi,
  IconX,
} from "./Icons";

function formatKey64(raw: string): string[] {
  const clean = raw.replace(/[\s_-]/g, "");
  return [
    clean.slice(0, 16),
    clean.slice(16, 32),
    clean.slice(32, 48),
    clean.slice(48, 64),
  ].filter(Boolean);
}

/* First-run / edit Alias Modal with Live Availability Check & 64-char Recovery Key */
export const AliasModal: React.FC<{
  identity: IdentityView;
  isFirstRun: boolean;
  onClaimed: (identity: IdentityView) => void;
  onRecovered: (identity: IdentityView) => void;
  onSkip: () => void;
}> = ({ identity, isFirstRun, onClaimed, onRecovered, onSkip }) => {
  const [mode, setMode] = useState<"claim" | "recover">("claim");

  // Claim state
  const [name, setName] = useState(
    identity.alias ? identity.alias.split("@")[0] : "",
  );
  const [email, setEmail] = useState("");
  const [check, setCheck] = useState<AliasCheckResult | null>(null);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [claimedKey, setClaimedKey] = useState<{
    alias: string;
    email: string;
    key: string;
    identity: IdentityView;
    mailMode: string;
    mailSent: boolean;
  } | null>(null);
  const [copiedKey, setCopiedKey] = useState(false);
  const [savedFileMsg, setSavedFileMsg] = useState<{ ok: boolean; text: string } | null>(null);

  // 2-Step Recovery state
  const [recAlias, setRecAlias] = useState("");
  const [recEmail, setRecEmail] = useState("");
  const [recKey, setRecKey] = useState("");
  const [challenge, setChallenge] = useState<{
    id: string;
    maskedEmail: string;
    deliveryMode: string;
  } | null>(null);
  const [otpCode, setOtpCode] = useState("");
  const [restoreId, setRestoreId] = useState(true);
  const [recError, setRecError] = useState<string | null>(null);
  const [recBusy, setRecBusy] = useState(false);

  const emailValid = /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(email.trim());
  const recEmailValid = /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(recEmail.trim());

  // Live debounced availability check (AnyDesk-style)
  useEffect(() => {
    if (mode !== "claim" || claimedKey) return;
    const trimmed = name.trim();
    if (!trimmed) {
      setCheck(null);
      setChecking(false);
      return;
    }
    setChecking(true);
    const timer = setTimeout(async () => {
      try {
        const res = await api.checkAliasAvailability(trimmed);
        setCheck(res);
      } catch {
        setCheck({
          normalized: null,
          valid: false,
          available: false,
          reason: "Kontrol edilemedi.",
          server_reachable: false,
        });
      } finally {
        setChecking(false);
      }
    }, 280);
    return () => clearTimeout(timer);
  }, [name, mode, claimedKey]);

  const handleClaim = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!check?.available || !emailValid) return;
    setBusy(true);
    setError(null);
    try {
      const res = await api.claimAlias(name.trim(), email.trim());
      setClaimedKey({
        alias: res.identity.alias || name.trim(),
        email: res.email,
        key: res.recovery_key,
        identity: res.identity,
        mailMode: res.mail_delivery_mode,
        mailSent: res.mail_sent,
      });
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDownloadTxt = async () => {
    if (!claimedKey) return;
    setSavedFileMsg(null);
    try {
      const savedPath = await api.saveRecoveryKeyFile(
        claimedKey.alias,
        claimedKey.identity.device_id_formatted,
        claimedKey.key,
      );
      setSavedFileMsg({ ok: true, text: `Kaydedildi: ${savedPath}` });
    } catch (err) {
      setSavedFileMsg({ ok: false, text: String(err) });
    }
  };

  const handleRequestOtp = async (e: React.FormEvent) => {
    e.preventDefault();
    setRecBusy(true);
    setRecError(null);
    try {
      const res = await api.requestAliasRecovery(
        recAlias.trim(),
        recEmail.trim(),
        recKey.trim(),
      );
      setChallenge({
        id: res.challenge_id,
        maskedEmail: res.masked_email,
        deliveryMode: res.delivery_mode,
      });
      setOtpCode("");
    } catch (err) {
      setRecError(String(err));
    } finally {
      setRecBusy(false);
    }
  };

  const handleConfirmOtp = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!challenge) return;
    setRecBusy(true);
    setRecError(null);
    try {
      const restored = await api.confirmAliasRecovery(
        challenge.id,
        otpCode.trim(),
        restoreId,
      );
      onRecovered(restored);
    } catch (err) {
      setRecError(String(err));
    } finally {
      setRecBusy(false);
    }
  };

  // Post-claim screen showing the 64-character recovery key
  if (claimedKey) {
    const groups = formatKey64(claimedKey.key);
    const groupedText = groups.join("-");
    return (
      <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
        <div className="w-full max-w-lg bg-slate-900 border border-emerald-500/40 rounded-2xl p-6 shadow-2xl space-y-4">
          <div className="flex items-center gap-3">
            <div className="w-10 h-10 rounded-xl bg-emerald-500/15 border border-emerald-400/30 flex items-center justify-center text-emerald-300">
              <IconShield className="w-5 h-5" />
            </div>
            <div>
              <h2 className="text-base font-semibold text-slate-100">
                {claimedKey.alias} Adına Kaydedildi!
              </h2>
              <p className="text-xs text-slate-400">
                Format sonrası geri almak için 64 haneli kurtarma anahtarınızı saklayın.
              </p>
            </div>
          </div>

          <div className="bg-amber-950/50 border border-amber-600/40 rounded-xl p-3 text-xs text-amber-200 leading-relaxed">
            <strong>ÖNEMLİ:</strong> Bu 64 haneli anahtar sunucuda düz metin olarak saklanmaz ve{" "}
            <strong>yalnızca bir kez</strong> gösterilir. Format sonrasında hem bu kod, hem{" "}
            <strong>{claimedKey.email}</strong> adresiniz hem de e-postanıza gelen 6 haneli kod
            istenecektir.
          </div>

          <div className="bg-emerald-950/40 border border-emerald-600/30 rounded-xl px-3.5 py-2 text-[11px] text-emerald-300">
            {claimedKey.mailMode === "local_outbox"
              ? `✓ Yerel test modu: Kurtarma e-postası Admin Paneli → E-posta Kayıtları sekmesine düştü (${claimedKey.email}).`
              : claimedKey.mailMode === "p2p_offline"
                ? `✓ P2P/DHT çevrimdışı modu: İsminiz global DHT ağına yayınlandı. Merkezi sunucu çevrimdışı olduğu için e-posta gönderilemedi — lütfen bu anahtarı kopyalayın veya PDF olarak indirin.`
                : claimedKey.mailMode === "supabase_outbox"
                  ? `✓ Takma adınız Supabase'e kaydedildi. Supabase dahili mail limiti nedeniyle e-posta outbox'a alındı (${claimedKey.email}) — lütfen aşağıdaki PDF'i indirin veya kodu kopyalayın.`
                  : claimedKey.mailSent
                    ? `✓ Kurtarma bilgisi Supabase üzerinden ${claimedKey.email} adresine gönderildi.`
                    : `⚠ E-posta gönderimi başarısız oldu; lütfen aşağıdaki PDF'i indirin.`}
          </div>

          <div className="bg-slate-950 border border-slate-800 rounded-xl p-4 space-y-2">
            <div className="text-[10px] uppercase tracking-wider text-slate-500">
              64 Haneli Kurtarma Anahtarınız
            </div>
            <div className="grid grid-cols-2 gap-2 font-mono text-sm font-bold text-emerald-300 selectable tracking-wider">
              {groups.map((g, i) => (
                <div
                  key={i}
                  className="surface-subtle rounded-lg px-3 py-2 text-center"
                >
                  {g}
                </div>
              ))}
            </div>
          </div>

          {savedFileMsg && (
            <div
              className={`rounded-lg px-3 py-2 text-[11px] font-mono break-all ${
                savedFileMsg.ok
                  ? "bg-emerald-950/60 border border-emerald-600/40 text-emerald-300"
                  : "bg-red-950/60 border border-red-600/40 text-red-300"
              }`}
            >
              {savedFileMsg.ok ? `✓ ${savedFileMsg.text}` : `✕ ${savedFileMsg.text}`}
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={async () => {
                  await navigator.clipboard.writeText(groupedText);
                  setCopiedKey(true);
                  setTimeout(() => setCopiedKey(false), 1800);
                }}
                className="px-3.5 py-2 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-100 text-xs font-medium flex items-center gap-1.5 cursor-pointer"
              >
                <IconCopy className="w-3.5 h-3.5" />
                {copiedKey ? "Kopyalandı!" : "Kopyala"}
              </button>
              <button
                type="button"
                onClick={handleDownloadTxt}
                className="px-3.5 py-2 rounded-lg bg-sky-500/15 hover:bg-sky-500/25 border border-sky-400/30 text-sky-300 text-xs font-medium cursor-pointer"
              >
                .pdf İndir
              </button>
            </div>
            <button
              type="button"
              onClick={() => onClaimed(claimedKey.identity)}
              className="px-4 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold cursor-pointer"
            >
              Güvenli Yere Kaydettim, Kapat
            </button>
          </div>
        </div>
      </div>
    );
  }

  const cleanRecLen = recKey.replace(/[\s_-]/g, "").length;

  return (
    <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
      <div className="w-full max-w-md bg-slate-900 border border-slate-700/80 rounded-2xl p-6 shadow-2xl space-y-4">
        <div className="flex items-center gap-3">
          <IconLogo className="w-10 h-9" />
          <div>
            <h2 className="text-base font-semibold text-slate-100">
              {isFirstRun ? "MYL AI DESK'e Hoş Geldiniz" : "Takma Ad Yönetimi"}
            </h2>
            <p className="text-xs text-slate-400">
              Anlık isim kontrolü ve 64 haneli format kurtarma sistemi.
            </p>
          </div>
        </div>

        {/* Mode Switcher */}
        <div className="grid grid-cols-2 p-1 rounded-xl bg-slate-950 border border-slate-800 text-xs">
          <button
            type="button"
            onClick={() => setMode("claim")}
            className={`py-1.5 rounded-lg font-medium cursor-pointer transition-colors ${
              mode === "claim" ? "bg-sky-500/20 text-sky-300" : "text-slate-400 hover:text-slate-200"
            }`}
          >
            Takma Ad Seç
          </button>
          <button
            type="button"
            onClick={() => setMode("recover")}
            className={`py-1.5 rounded-lg font-medium cursor-pointer transition-colors ${
              mode === "recover" ? "bg-sky-500/20 text-sky-300" : "text-slate-400 hover:text-slate-200"
            }`}
          >
            Format Sonrası Kurtar
          </button>
        </div>

        {mode === "claim" ? (
          <form onSubmit={handleClaim} className="space-y-4">
            <div className="bg-slate-950 border border-slate-800 rounded-xl p-3 text-center">
              <div className="text-[10px] uppercase tracking-wider text-slate-500">
                Benzersiz Bağlantı Numaranız
              </div>
              <div className="font-mono text-lg font-bold tracking-widest text-sky-300 mt-0.5 selectable">
                {identity.device_id_formatted}
              </div>
            </div>

            <div>
              <div className="flex items-center justify-between mb-1.5">
                <label className="text-xs font-medium text-slate-300">
                  Kolay Bağlantı İsmi
                </label>
                {/* Live availability badge */}
                {name.trim().length > 0 && (
                  <span
                    className={`text-[11px] font-medium ${
                      checking
                        ? "text-slate-400"
                        : check?.available
                          ? "text-emerald-400"
                          : "text-red-400"
                    }`}
                  >
                    {checking
                      ? "Kontrol ediliyor..."
                      : check?.available
                        ? check.server_reachable
                          ? "✓ Bu isim uygun"
                          : "✓ Uygun (P2P/DHT)"
                        : `✕ ${check?.reason || "Uygun değil"}`}
                  </span>
                )}
              </div>
              <div
                className={`flex items-center bg-slate-950 border rounded-xl overflow-hidden transition-colors ${
                  checking
                    ? "border-slate-600"
                    : name.trim().length > 0 && check
                      ? check.available
                        ? "border-emerald-500/70"
                        : "border-red-500/70"
                      : "border-slate-700 focus-within:border-sky-400"
                }`}
              >
                <input
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="murat"
                  autoFocus
                  className="flex-1 px-3 py-2.5 bg-transparent text-sm text-slate-100 focus:outline-none"
                />
                <span className="px-3 py-2.5 bg-slate-800/80 text-xs font-mono text-sky-300 border-l border-slate-700">
                  @myldesk
                </span>
              </div>
              <p className="text-[11px] text-slate-500 mt-1">
                3–32 karakter (a-z, 0-9, nokta, tire, alt tire).
              </p>
            </div>

            <div>
              <label className="block text-xs font-medium text-slate-300 mb-1.5">
                E-posta Adresiniz (Zorunlu)
              </label>
              <input
                type="email"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
                placeholder="ornek@muratyalcin.com.tr"
                required
                className={`w-full px-3 py-2.5 rounded-xl bg-slate-950 border text-sm text-slate-100 focus:outline-none ${
                  email.trim().length > 0 && !emailValid
                    ? "border-red-500/70"
                    : "border-slate-700 focus:border-sky-400"
                }`}
              />
              <p className="text-[11px] text-slate-500 mt-1">
                64 haneli kurtarma kodu ve format sonrası 6 haneli doğrulama kodu buraya gönderilir.
              </p>
              {error && <p className="text-xs text-red-400 mt-1.5">{error}</p>}
            </div>

            <div className="flex items-center justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={onSkip}
                className="px-4 py-2 rounded-lg text-xs text-slate-300 hover:bg-slate-800 cursor-pointer"
              >
                {isFirstRun ? "Şimdi değil" : "İptal"}
              </button>
              <button
                type="submit"
                disabled={busy || checking || !check?.available || !emailValid}
                className="px-4 py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-xs font-semibold cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed"
              >
                {busy ? "Kaydediliyor..." : "Kaydet ve Yayınla"}
              </button>
            </div>
          </form>
        ) : !challenge ? (
          <form onSubmit={handleRequestOtp} className="space-y-3">
            <div>
              <label className="block text-xs font-medium text-slate-300 mb-1">
                Eski Takma Adınız
              </label>
              <div className="flex items-center bg-slate-950 border border-slate-700 rounded-xl overflow-hidden focus-within:border-sky-400">
                <input
                  value={recAlias}
                  onChange={(e) => setRecAlias(e.target.value)}
                  placeholder="murat"
                  required
                  className="flex-1 px-3 py-2 bg-transparent text-sm text-slate-100 focus:outline-none"
                />
                <span className="px-3 py-2 bg-slate-800/80 text-xs font-mono text-sky-300 border-l border-slate-700">
                  @myldesk
                </span>
              </div>
            </div>

            <div>
              <label className="block text-xs font-medium text-slate-300 mb-1">
                Kayıtlı E-posta Adresiniz
              </label>
              <input
                type="email"
                value={recEmail}
                onChange={(e) => setRecEmail(e.target.value)}
                placeholder="ornek@muratyalcin.com.tr"
                required
                className="w-full px-3 py-2 rounded-xl bg-slate-950 border border-slate-700 text-sm text-slate-100 focus:outline-none focus:border-sky-400"
              />
            </div>

            <div>
              <div className="flex items-center justify-between mb-1">
                <label className="text-xs font-medium text-slate-300">
                  64 Haneli Kurtarma Anahtarı
                </label>
                <span
                  className={`text-[10px] font-mono ${
                    cleanRecLen === 64 ? "text-emerald-400" : "text-slate-500"
                  }`}
                >
                  {cleanRecLen} / 64
                </span>
              </div>
              <textarea
                value={recKey}
                onChange={(e) => setRecKey(e.target.value)}
                rows={3}
                placeholder="XXXXXXXXXXXXXXXX-XXXXXXXXXXXXXXXX-XXXXXXXXXXXXXXXX-XXXXXXXXXXXXXXXX"
                required
                className="w-full px-3 py-2 rounded-xl bg-slate-950 border border-slate-700 text-xs font-mono text-slate-100 focus:outline-none focus:border-sky-400"
              />
            </div>

            {recError && <p className="text-xs text-red-400">{recError}</p>}

            <div className="flex items-center justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={onSkip}
                className="px-4 py-2 rounded-lg text-xs text-slate-300 hover:bg-slate-800 cursor-pointer"
              >
                İptal
              </button>
              <button
                type="submit"
                disabled={recBusy || cleanRecLen !== 64 || !recEmailValid}
                className="px-4 py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-xs font-semibold cursor-pointer disabled:opacity-40"
              >
                {recBusy ? "Doğrulanıyor..." : "6 Haneli Kod Gönder"}
              </button>
            </div>
          </form>
        ) : (
          <form onSubmit={handleConfirmOtp} className="space-y-4">
            <div className="bg-emerald-950/40 border border-emerald-600/35 rounded-xl p-3 text-xs text-emerald-200 leading-relaxed">
              <strong>{challenge.maskedEmail}</strong> adresine <strong>6 haneli doğrulama kodu</strong>{" "}
              gönderildi (10 dk geçerli).
              {challenge.deliveryMode === "local_outbox" && (
                <div className="mt-1 text-[11px] text-amber-300">
                  Yerel test modu: Kodu Admin Paneli → E-posta Kayıtları sekmesinden görebilirsiniz.
                </div>
              )}
            </div>

            <div>
              <label className="block text-xs font-medium text-slate-300 mb-1.5 text-center">
                6 Haneli Doğrulama Kodu
              </label>
              <input
                value={otpCode}
                onChange={(e) => setOtpCode(e.target.value.replace(/\D/g, "").slice(0, 6))}
                placeholder="123456"
                inputMode="numeric"
                autoFocus
                required
                className="w-full px-3 py-3 rounded-xl bg-slate-950 border border-slate-700 text-center font-mono text-2xl font-bold tracking-[0.4em] text-emerald-300 focus:outline-none focus:border-emerald-400"
              />
            </div>

            <label className="flex items-center justify-between gap-3 text-xs text-slate-300 cursor-pointer">
              <span>Eski 16 haneli numaramı da geri yükle</span>
              <input
                type="checkbox"
                checked={restoreId}
                onChange={(e) => setRestoreId(e.target.checked)}
                className="setting-check"
              />
            </label>

            {recError && <p className="text-xs text-red-400">{recError}</p>}

            <div className="flex items-center justify-between gap-2 pt-1">
              <button
                type="button"
                onClick={() => {
                  setChallenge(null);
                  setRecError(null);
                }}
                className="px-3 py-2 rounded-lg text-xs text-slate-400 hover:bg-slate-800 cursor-pointer"
              >
                ← Geri
              </button>
              <button
                type="submit"
                disabled={recBusy || otpCode.length !== 6}
                className="px-4 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold cursor-pointer disabled:opacity-40"
              >
                {recBusy ? "Onaylanıyor..." : "Doğrula ve İsmimi Geri Al"}
              </button>
            </div>
          </form>
        )}
      </div>
    </div>
  );
};

/* Incoming Connection Consent Modal */
export const IncomingModal: React.FC<{
  lang: string;
  req: IncomingRequestPayload;
  onRespond: (accept: boolean, allowInput: boolean, allowClipboard: boolean) => void;
}> = ({ lang, req, onRespond }) => {
  const t = dict(lang);
  const [allowInput, setAllowInput] = useState(true);
  const [allowClipboard, setAllowClipboard] = useState(true);

  return (
    <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
      <div className="w-full max-w-md bg-slate-900 border border-sky-500/50 rounded-xl p-6 shadow-2xl space-y-4">
        <div className="flex items-center gap-3">
          <div className="w-10 h-10 rounded-full bg-sky-900/70 border border-sky-500/40 flex items-center justify-center text-sky-300">
            <IconShield className="w-5 h-5" />
          </div>
          <div>
            <h2 className="text-base font-semibold text-slate-100">{t.incomingTitle}</h2>
            <p className="text-xs text-slate-400">
              {req.caller_hostname} bilgisayarınıza bağlanmak istiyor
            </p>
          </div>
        </div>

        <div className="bg-slate-950 border border-slate-800 rounded-lg p-3.5 space-y-1.5 text-xs">
          <div className="flex justify-between">
            <span className="text-slate-500">Kimlik:</span>
            <span className="text-sky-300 font-mono font-semibold">
              {req.caller_alias || req.caller_hostname}
            </span>
          </div>
          <div className="flex justify-between">
            <span className="text-slate-500">16 Haneli ID:</span>
            <span className="text-slate-200 font-mono">{req.caller_id}</span>
          </div>
          <div className="flex justify-between">
            <span className="text-slate-500">Güvenlik İzi:</span>
            <span className="text-emerald-300 font-mono font-bold tracking-wider">
              {req.fingerprint}
            </span>
          </div>
        </div>

        <div className="space-y-2 text-xs text-slate-300">
          <label className="flex items-center justify-between gap-3 cursor-pointer">
            <span>{t.allowInput}</span>
            <input
              type="checkbox"
              checked={allowInput}
              onChange={(e) => setAllowInput(e.target.checked)}
              className="setting-check"
            />
          </label>
          <label className="flex items-center justify-between gap-3 cursor-pointer">
            <span>{t.allowClipboard}</span>
            <input
              type="checkbox"
              checked={allowClipboard}
              onChange={(e) => setAllowClipboard(e.target.checked)}
              className="setting-check"
            />
          </label>
        </div>

        <div className="grid grid-cols-2 gap-3 pt-2">
          <button
            onClick={() => onRespond(false, false, false)}
            className="py-2.5 rounded-lg bg-red-900/70 hover:bg-red-700 text-red-100 text-xs font-semibold cursor-pointer"
          >
            {t.reject}
          </button>
          <button
            onClick={() => onRespond(true, allowInput, allowClipboard)}
            className="py-2.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold cursor-pointer"
          >
            {t.accept}
          </button>
        </div>
      </div>
    </div>
  );
};

/* Device Create/Edit Modal */
export const DeviceModal: React.FC<{
  initial: SavedDevice | null;
  onSave: (dev: SavedDevice) => Promise<void>;
  onClose: () => void;
}> = ({ initial, onSave, onClose }) => {
  const [name, setName] = useState(initial?.name ?? "");
  const [target, setTarget] = useState(initial?.target ?? "");
  const [tags, setTags] = useState(initial?.tags.join(", ") ?? "");
  const [savedPassword, setSavedPassword] = useState(initial?.saved_password ?? "");
  const [notes, setNotes] = useState(initial?.notes ?? "");
  const [favorite, setFavorite] = useState(initial?.favorite ?? true);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim() || !target.trim()) return;
    await onSave({
      id: initial?.id ?? crypto.randomUUID(),
      folder_id: initial?.folder_id ?? null,
      name: name.trim(),
      target: target.trim(),
      tags: tags
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean),
      notes,
      saved_password: savedPassword ? savedPassword : null,
      preferred_quality: initial?.preferred_quality ?? "auto",
      last_connected_ms: initial?.last_connected_ms ?? null,
      favorite,
    });
    onClose();
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/70 flex items-center justify-center p-4">
      <form
        onSubmit={submit}
        className="w-full max-w-md bg-slate-900 border border-slate-700 rounded-xl p-5 shadow-2xl space-y-3"
      >
        <div className="flex items-center justify-between">
          <h2 className="text-sm font-semibold text-slate-100">
            {initial ? "Cihazı Düzenle" : "Yeni Cihaz Ekle"}
          </h2>
          <button type="button" onClick={onClose} className="text-slate-400 hover:text-slate-100 cursor-pointer">
            <IconX />
          </button>
        </div>

        <input
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="Cihaz adı (ör. Ofis Bilgisayarım)"
          required
          className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-slate-700 text-xs text-slate-100 focus:outline-none focus:border-sky-400"
        />
        <input
          value={target}
          onChange={(e) => setTarget(e.target.value)}
          placeholder="Hedef: murat@myldesk veya 16 haneli ID"
          required
          className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-slate-700 text-xs font-mono text-slate-100 focus:outline-none focus:border-sky-400"
        />
        <input
          value={tags}
          onChange={(e) => setTags(e.target.value)}
          placeholder="Etiketler (virgülle ayır: ofis, windows)"
          className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-slate-700 text-xs text-slate-100 focus:outline-none focus:border-sky-400"
        />
        <input
          type="password"
          value={savedPassword}
          onChange={(e) => setSavedPassword(e.target.value)}
          placeholder="Gözetimsiz erişim şifresi (isteğe bağlı, şifreli kasada saklanır)"
          className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-slate-700 text-xs text-slate-100 focus:outline-none focus:border-sky-400"
        />
        <textarea
          value={notes}
          onChange={(e) => setNotes(e.target.value)}
          placeholder="Notlar..."
          rows={2}
          className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-slate-700 text-xs text-slate-100 focus:outline-none focus:border-sky-400"
        />
        <label className="flex items-center justify-between gap-3 text-xs text-slate-300 cursor-pointer pt-1">
          <span>Favorilere sabitle</span>
          <input
            type="checkbox"
            checked={favorite}
            onChange={(e) => setFavorite(e.target.checked)}
            className="setting-check"
          />
        </label>

        <div className="flex justify-end gap-2 pt-1">
          <button type="button" onClick={onClose} className="px-3 py-1.5 rounded text-xs text-slate-300 hover:bg-slate-800 cursor-pointer">
            İptal
          </button>
          <button type="submit" className="px-4 py-1.5 rounded bg-sky-600 hover:bg-sky-500 text-white text-xs font-semibold cursor-pointer">
            Kaydet
          </button>
        </div>
      </form>
    </div>
  );
};

/* Settings Modal */
export const SettingsModal: React.FC<{
  identity: IdentityView;
  installStatus: InstallStatus;
  settings: AppSettings;
  trustedPeers: Record<string, TrustedPeer>;
  updateInfo: UpdateInfo | null;
  onCheckUpdate: () => Promise<UpdateInfo>;
  onInstallUpdate: (info: UpdateInfo) => Promise<void>;
  onUpdateSettings: (s: AppSettings) => Promise<void>;
  onSetUnattended: (password: string, enabled: boolean) => Promise<string | null>;
  onRemoveTrusted: (key: string) => Promise<void>;
  onOpenInstall: () => void;
  onUninstall: () => Promise<string | null>;
  onClose: () => void;
}> = ({
  identity,
  installStatus,
  settings,
  trustedPeers,
  updateInfo,
  onCheckUpdate,
  onInstallUpdate,
  onUpdateSettings,
  onSetUnattended,
  onRemoveTrusted,
  onOpenInstall,
  onUninstall,
  onClose,
}) => {
  const [unattPw, setUnattPw] = useState("");
  const [unattEnabled, setUnattEnabled] = useState(settings.allow_unattended);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [copiedEid, setCopiedEid] = useState(false);
  const [checkingUpd, setCheckingUpd] = useState(false);
  const [updFeedback, setUpdFeedback] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<"genel" | "guvenlik" | "sistem" | "portal">("genel");

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  // Captive portal (FortiGate) auto-login state
  const [cpEnabled, setCpEnabled] = useState(false);
  const [cpUsername, setCpUsername] = useState("");
  const [cpPassword, setCpPassword] = useState("");
  const [cpHasPassword, setCpHasPassword] = useState(false);
  const [cpPortalUrl, setCpPortalUrl] = useState("");
  const [cpInterval, setCpInterval] = useState(60);
  const [cpStatus, setCpStatus] = useState<CaptivePortalStatus | null>(null);
  const [cpSaving, setCpSaving] = useState(false);
  const [cpTesting, setCpTesting] = useState(false);
  const [cpFeedback, setCpFeedback] = useState<string | null>(null);

  useEffect(() => {
    let active = true;
    const applyView = (view: CaptivePortalView) => {
      if (!active) return;
      setCpEnabled(view.enabled);
      setCpUsername(view.username);
      setCpHasPassword(view.has_password);
      setCpPortalUrl(view.portal_url);
      setCpInterval(view.check_interval_secs || 60);
      setCpStatus(view.status);
    };
    api
      .getCaptivePortalState()
      .then(applyView)
      .catch(() => {});

    let unlistenFn: (() => void) | null = null;
    listen<CaptivePortalStatus>("captive-portal-status", (ev) => {
      if (active) setCpStatus(ev.payload);
    })
      .then((fn) => {
        if (active) unlistenFn = fn;
        else fn();
      })
      .catch(() => {});

    return () => {
      active = false;
      if (unlistenFn) unlistenFn();
    };
  }, []);

  const handleSaveCaptive = async () => {
    setCpSaving(true);
    setCpFeedback(null);
    try {
      const view = await api.saveCaptivePortalConfig({
        enabled: cpEnabled,
        username: cpUsername,
        password: cpPassword.length > 0 ? cpPassword : null,
        portalUrl: cpPortalUrl.trim() || null,
        checkIntervalSecs: Math.max(20, Math.min(600, Number(cpInterval) || 60)),
      });
      setCpEnabled(view.enabled);
      setCpHasPassword(view.has_password);
      setCpPortalUrl(view.portal_url);
      setCpInterval(view.check_interval_secs);
      setCpStatus(view.status);
      setCpPassword("");
      setCpFeedback("Şifreli kasaya kaydedildi.");
    } catch (e) {
      setCpFeedback(`Hata: ${String(e)}`);
    } finally {
      setCpSaving(false);
    }
  };

  const handleTestCaptive = async () => {
    setCpTesting(true);
    setCpFeedback(null);
    try {
      // Save unsaved edits first so test always uses the visible form values.
      await api.saveCaptivePortalConfig({
        enabled: cpEnabled,
        username: cpUsername,
        password: cpPassword.length > 0 ? cpPassword : null,
        portalUrl: cpPortalUrl.trim() || null,
        checkIntervalSecs: Math.max(20, Math.min(600, Number(cpInterval) || 60)),
      });
      if (cpPassword.length > 0) setCpPassword("");
      const view = await api.testCaptivePortalNow();
      setCpHasPassword(view.has_password);
      setCpStatus(view.status);
      setCpFeedback(view.status.message);
    } catch (e) {
      setCpFeedback(`Test hatası: ${String(e)}`);
    } finally {
      setCpTesting(false);
    }
  };

  const patch = (partial: Partial<AppSettings>) =>
    void onUpdateSettings({ ...settings, ...partial });

  const portalDotClass =
    cpStatus?.state === "online" || cpStatus?.state === "authenticated"
      ? "bg-emerald-400"
      : cpStatus?.state === "paused_lockout" ||
          cpStatus?.state === "auth_failed" ||
          cpStatus?.state === "captcha_blocked"
        ? "bg-red-400"
        : cpStatus?.state && cpStatus.state !== "disabled"
          ? "bg-amber-400"
          : null;

  const navItems: Array<{
    id: "genel" | "guvenlik" | "sistem" | "portal";
    label: string;
    desc: string;
    icon: React.ReactNode;
    dot?: React.ReactNode;
  }> = [
    {
      id: "genel",
      label: "Genel & Görünüm",
      desc: "Tema, dil, varsayılan kalite ve direkt P2P bağlantı anahtarı.",
      icon: <IconMonitor className="w-4 h-4 shrink-0" />,
    },
    {
      id: "guvenlik",
      label: "Güvenlik & Erişim",
      desc: "Bağlantı onayları, pano dosya aktarımı, gözetimsiz erişim ve TOFU güven listesi.",
      icon: <IconShield className="w-4 h-4 shrink-0" />,
    },
    {
      id: "sistem",
      label: "Kurulum & Sürüm",
      desc: "Sistem servisi, otomatik başlatma ve uygulama güncelleme ayarları.",
      icon: <IconRefresh className="w-4 h-4 shrink-0" />,
      dot: updateInfo?.update_available ? (
        <span className="w-2 h-2 rounded-full bg-emerald-400 animate-pulse shrink-0" />
      ) : null,
    },
    {
      id: "portal",
      label: "Kurumsal Portal",
      desc: "FortiGate ve kurumsal ağ captive portal otomatik oturum yenileme.",
      icon: <IconWifi className="w-4 h-4 shrink-0" />,
      dot: portalDotClass ? (
        <span className={`w-2 h-2 rounded-full shrink-0 ${portalDotClass}`} />
      ) : null,
    },
  ];

  const activeMeta = navItems.find((n) => n.id === activeTab) ?? navItems[0];
  const trustedList = Object.entries(trustedPeers);

  return (
    <div
      className="fixed inset-0 z-50 bg-black/70 backdrop-blur-[2px] flex items-center justify-center p-4"
      onClick={onClose}
    >
      <div
        className="w-full max-w-[920px] h-[560px] max-h-[88vh] bg-slate-900 border border-slate-700/80 rounded-2xl shadow-2xl overflow-hidden flex flex-col sm:flex-row"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Left Navigation Rail */}
        <aside className="w-full sm:w-56 shrink-0 bg-slate-950/90 border-b sm:border-b-0 sm:border-r border-slate-800/90 p-3.5 flex flex-col justify-between gap-3">
          <div className="space-y-3">
            <div className="flex items-center gap-2.5 px-2 pt-0.5">
              <div className="w-8 h-8 rounded-lg bg-sky-500/15 border border-sky-500/30 flex items-center justify-center text-sky-300 shrink-0">
                <IconSettings className="w-4 h-4" />
              </div>
              <div className="min-w-0">
                <h2 className="text-sm font-semibold text-slate-100 leading-tight">Ayarlar</h2>
                <div className="text-[10.5px] text-slate-500 font-medium tracking-wide">
                  MYL AI DESK
                </div>
              </div>
            </div>

            <nav className="flex flex-row sm:flex-col flex-wrap gap-1">
              {navItems.map((item) => {
                const active = item.id === activeTab;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => setActiveTab(item.id)}
                    className={`flex items-center justify-between gap-2 px-3 py-2 rounded-xl text-xs font-medium transition-colors cursor-pointer border ${
                      active
                        ? "bg-sky-500/15 text-sky-300 border-sky-500/35"
                        : "text-slate-400 hover:text-slate-100 hover:bg-slate-800/60 border-transparent"
                    }`}
                  >
                    <span className="flex items-center gap-2.5 truncate">
                      {item.icon}
                      <span className="truncate">{item.label}</span>
                    </span>
                    {item.dot}
                  </button>
                );
              })}
            </nav>
          </div>

          <div className="hidden sm:flex items-center justify-between px-2.5 py-2 rounded-xl bg-slate-900/90 border border-slate-800/80 text-[10.5px]">
            <span className="text-slate-500 font-medium">MYL AI DESK</span>
            <span className="font-mono text-sky-300">
              v{updateInfo?.current_version ?? "0.2.32"}
            </span>
          </div>
        </aside>

        {/* Right Content Pane */}
        <div className="flex-1 min-w-0 flex flex-col">
          <div className="px-6 py-4 border-b border-slate-800/80 flex items-center justify-between gap-3 shrink-0">
            <div className="min-w-0">
              <h3 className="text-sm font-semibold text-slate-100">{activeMeta.label}</h3>
              <p className="text-[11px] text-slate-400 mt-0.5 truncate">{activeMeta.desc}</p>
            </div>
            <button
              type="button"
              onClick={onClose}
              className="p-1.5 rounded-lg text-slate-400 hover:text-slate-100 hover:bg-slate-800/70 transition-colors cursor-pointer shrink-0"
              aria-label="Kapat"
            >
              <IconX className="w-4 h-4" />
            </button>
          </div>

          <div className="flex-1 p-5 overflow-y-auto">
            {/* TAB: GENEL & GÖRÜNÜM */}
            {activeTab === "genel" && (
              <div className="space-y-3.5 text-xs">
                {/* 12 Modern Theme Swatches */}
                <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-3.5 space-y-3">
                  <div className="flex items-center justify-between gap-2">
                    <h4 className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                      Tema Seçimi (12 Modern Tema)
                    </h4>
                    <span className="text-[10px] text-slate-500">
                      Tıkladığınızda anında uygulanır
                    </span>
                  </div>

                  <div className="space-y-2.5">
                    <div>
                      <div className="text-[10px] font-semibold uppercase tracking-wider text-slate-500 mb-1.5">
                        Koyu Temalar (6)
                      </div>
                      <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
                        {THEME_CATALOG.filter((th) => th.mode === "dark").map((th) => {
                          const selected = settings.theme === th.id;
                          return (
                            <button
                              key={th.id}
                              type="button"
                              onClick={() => patch({ theme: th.id as ThemeMode })}
                              className={`flex items-center gap-2 px-2.5 py-2 rounded-xl border text-left transition-all cursor-pointer ${
                                selected
                                  ? "bg-sky-500/15 border-sky-400/60 text-slate-100"
                                  : "bg-slate-900/80 border-slate-800 text-slate-300 hover:border-slate-700"
                              }`}
                            >
                              <span className="flex items-center shrink-0 rounded-full overflow-hidden border border-slate-700/60">
                                {th.swatches.map((hex, i) => (
                                  <span
                                    key={i}
                                    className="w-3 h-4"
                                    style={{ backgroundColor: hex }}
                                  />
                                ))}
                              </span>
                              <span className="text-[11px] font-medium truncate">{th.name}</span>
                            </button>
                          );
                        })}
                      </div>
                    </div>

                    <div>
                      <div className="text-[10px] font-semibold uppercase tracking-wider text-slate-500 mb-1.5">
                        Açık Temalar (6)
                      </div>
                      <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
                        {THEME_CATALOG.filter((th) => th.mode === "light").map((th) => {
                          const selected = settings.theme === th.id;
                          return (
                            <button
                              key={th.id}
                              type="button"
                              onClick={() => patch({ theme: th.id as ThemeMode })}
                              className={`flex items-center gap-2 px-2.5 py-2 rounded-xl border text-left transition-all cursor-pointer ${
                                selected
                                  ? "bg-sky-500/15 border-sky-400/60 text-slate-100"
                                  : "bg-slate-900/80 border-slate-800 text-slate-300 hover:border-slate-700"
                              }`}
                            >
                              <span className="flex items-center shrink-0 rounded-full overflow-hidden border border-slate-700/50">
                                {th.swatches.map((hex, i) => (
                                  <span
                                    key={i}
                                    className="w-3 h-4"
                                    style={{ backgroundColor: hex }}
                                  />
                                ))}
                              </span>
                              <span className="text-[11px] font-medium truncate">{th.name}</span>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  </div>
                </section>

                {/* 3 Distinct Style Modes */}
                <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-3.5 space-y-2.5">
                  <h4 className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                    Görsel Stil
                  </h4>
                  <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                    {LOOK_CATALOG.map((lk) => {
                      const selected = settings.look === lk.id;
                      return (
                        <button
                          key={lk.id}
                          type="button"
                          onClick={() => patch({ look: lk.id as LookMode })}
                          className={`p-2.5 rounded-xl border text-left transition-all cursor-pointer ${
                            selected
                              ? "bg-sky-500/15 border-sky-400/60 text-slate-100"
                              : "bg-slate-900/80 border-slate-800 text-slate-300 hover:border-slate-700"
                          }`}
                        >
                          <div className="text-xs font-semibold flex items-center justify-between gap-1">
                            <span>{lk.name}</span>
                            {selected && (
                              <span className="w-2 h-2 rounded-full bg-sky-400 shrink-0" />
                            )}
                          </div>
                          <div className="text-[10px] text-slate-500 mt-0.5 leading-snug">
                            {lk.desc}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </section>

                {/* Language, Default Quality & P2P Key */}
                <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
                  <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-3.5 space-y-2.5">
                    <h4 className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                      Dil &amp; Görüntü Kalitesi
                    </h4>
                    <div className="grid grid-cols-2 gap-2.5">
                      <label className="space-y-1">
                        <span className="text-slate-400">Dil</span>
                        <select
                          value={settings.language}
                          onChange={(e) => patch({ language: e.target.value })}
                          className="w-full bg-slate-900 border border-slate-700/90 rounded-lg px-2.5 py-1.5 text-slate-100"
                        >
                          <option value="tr">Türkçe</option>
                          <option value="en">English</option>
                        </select>
                      </label>
                      <label className="space-y-1">
                        <span className="text-slate-400">Varsayılan Kalite</span>
                        <select
                          value={settings.default_quality}
                          onChange={(e) =>
                            patch({ default_quality: e.target.value as QualityPreset })
                          }
                          className="w-full bg-slate-900 border border-slate-700/90 rounded-lg px-2.5 py-1.5 text-slate-100"
                        >
                          <option value="auto">Otomatik</option>
                          <option value="ultra">En Yüksek (Orijinal)</option>
                          <option value="high">Yüksek</option>
                          <option value="balanced">Dengeli</option>
                          <option value="low_bandwidth">Düşük Bant</option>
                        </select>
                      </label>
                    </div>
                  </section>

                  <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-3.5 space-y-2">
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                        Direkt P2P Anahtarı
                      </span>
                      <button
                        type="button"
                        onClick={async () => {
                          await navigator.clipboard.writeText(identity.endpoint_id);
                          setCopiedEid(true);
                          setTimeout(() => setCopiedEid(false), 1600);
                        }}
                        className="px-2 py-0.5 rounded-lg bg-slate-800 hover:bg-slate-700 text-sky-300 text-[10.5px] flex items-center gap-1 cursor-pointer"
                      >
                        <IconCopy className="w-3 h-3" />
                        {copiedEid ? "Kopyalandı" : "Kopyala"}
                      </button>
                    </div>
                    <div className="font-mono text-[10px] text-slate-200 bg-slate-900 border border-slate-800 rounded-lg px-2.5 py-2 break-all selectable">
                      {identity.endpoint_id}
                    </div>
                  </section>
                </div>
              </div>
            )}

            {/* TAB: GÜVENLİK & ERİŞİM */}
            {activeTab === "guvenlik" && (
              <div className="grid grid-cols-1 md:grid-cols-2 gap-4 h-full text-xs">
                <div className="space-y-4">
                  <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-4 space-y-3.5">
                    <h4 className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                      Erişim &amp; Pano İzinleri
                    </h4>
                    <label className="flex items-center justify-between gap-3 cursor-pointer">
                      <div>
                        <span className="text-slate-200 font-medium">
                          Her gelen bağlantıda onay iste
                        </span>
                        <div className="text-[10.5px] text-slate-500 mt-0.5">
                          Gelen istekleri kabul etmeden önce ekranda onay penceresi gösterilir.
                        </div>
                      </div>
                      <input
                        type="checkbox"
                        checked={settings.require_consent}
                        onChange={(e) => patch({ require_consent: e.target.checked })}
                        className="setting-check shrink-0"
                      />
                    </label>
                    <label className="flex items-center justify-between gap-3 pt-3 border-t border-slate-800/80 cursor-pointer">
                      <div>
                        <span className="text-slate-200 font-medium">
                          Dosya Kopyala-Yapıştır Transferi
                        </span>
                        <div className="text-[10.5px] text-slate-500 mt-0.5">
                          Ctrl+C / Ctrl+V ile kopyalanan dosyaları doğrudan karşı tarafa yapıştırır.
                        </div>
                      </div>
                      <input
                        type="checkbox"
                        checked={settings.clipboard_file_transfer ?? true}
                        onChange={(e) => patch({ clipboard_file_transfer: e.target.checked })}
                        className="setting-check shrink-0"
                      />
                    </label>
                  </section>

                  <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-4 space-y-3">
                    <label className="flex items-center justify-between gap-3 cursor-pointer">
                      <div>
                        <span className="text-slate-200 font-medium">
                          Gözetimsiz Erişim (Şifre ile)
                        </span>
                        <div className="text-[10.5px] text-slate-500 mt-0.5">
                          Başında kimse yokken belirlediğiniz şifreyle bağlanabilirsiniz.
                        </div>
                      </div>
                      <input
                        type="checkbox"
                        checked={unattEnabled}
                        onChange={(e) => setUnattEnabled(e.target.checked)}
                        className="setting-check shrink-0"
                      />
                    </label>
                    <div className="flex gap-2">
                      <input
                        type="password"
                        value={unattPw}
                        onChange={(e) => setUnattPw(e.target.value)}
                        placeholder={
                          settings.unattended_password_hash
                            ? "Yeni şifre belirle (opsiyonel)"
                            : "En az 6 karakterli şifre"
                        }
                        className="flex-1 min-w-0 px-3 py-2 rounded-lg bg-slate-900 border border-slate-700/90 text-slate-100"
                      />
                      <button
                        type="button"
                        onClick={async () => {
                          const err = await onSetUnattended(unattPw, unattEnabled);
                          setFeedback(err ?? "Gözetimsiz erişim güncellendi.");
                          if (!err) setUnattPw("");
                        }}
                        className="px-3.5 py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-white font-semibold cursor-pointer shrink-0"
                      >
                        Kaydet
                      </button>
                    </div>
                    {feedback && <div className="text-[11px] text-emerald-400">{feedback}</div>}
                  </section>
                </div>

                <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-4 flex flex-col min-h-[220px]">
                  <div className="flex items-center justify-between gap-2 mb-3 shrink-0">
                    <h4 className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                      Güvenilen Cihaz Parmak İzleri (TOFU)
                    </h4>
                    <span className="px-2 py-0.5 rounded-full bg-slate-800 text-slate-300 font-mono text-[10px]">
                      {trustedList.length}
                    </span>
                  </div>
                  {trustedList.length === 0 ? (
                    <div className="flex-1 flex items-center justify-center text-center text-slate-500 text-[11px] px-4">
                      Henüz sabitlenmiş cihaz kimliği yok.
                    </div>
                  ) : (
                    <div className="flex-1 overflow-y-auto space-y-2 pr-1">
                      {trustedList.map(([key, tp]) => (
                        <div
                          key={key}
                          className="flex items-center justify-between gap-2 px-3 py-2.5 rounded-lg bg-slate-900 border border-slate-800"
                        >
                          <div className="min-w-0">
                            <div className="text-slate-200 font-mono truncate">{tp.target_key}</div>
                            <div className="text-[10px] text-emerald-400 font-mono mt-0.5 truncate">
                              İz: {tp.fingerprint} · ID: {tp.device_id}
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={() => void onRemoveTrusted(key)}
                            className="p-1.5 rounded-lg hover:bg-slate-800 text-slate-400 hover:text-red-400 cursor-pointer shrink-0"
                            title="Güveni kaldır"
                          >
                            <IconTrash />
                          </button>
                        </div>
                      ))}
                    </div>
                  )}
                </section>
              </div>
            )}

            {/* TAB: KURULUM & SÜRÜM */}
            {activeTab === "sistem" && (
              <div className="grid grid-cols-1 md:grid-cols-2 gap-4 text-xs">
                <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-4 flex flex-col justify-between gap-4">
                  <div className="space-y-3">
                    <h4 className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                      Kurulum ve Servis
                    </h4>
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-slate-300">Çalışma Modu</span>
                      <span
                        className={`px-2.5 py-0.5 rounded-full text-[10.5px] font-medium ${
                          installStatus.running_from_installed
                            ? "bg-emerald-500/15 text-emerald-300"
                            : "bg-amber-500/15 text-amber-300"
                        }`}
                      >
                        {installStatus.running_from_installed
                          ? installStatus.scope === "system"
                            ? "Kurulu (Sistem / Servis)"
                            : "Kurulu (Kullanıcı)"
                          : "Taşınabilir Tek Dosya"}
                      </span>
                    </div>
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-slate-400">Otomatik Başlatma</span>
                      <span
                        className={
                          installStatus.autostart_enabled ? "text-emerald-400" : "text-slate-500"
                        }
                      >
                        {installStatus.autostart_enabled
                          ? installStatus.service_installed
                            ? "Etkin (Yönetici Görevi + Run)"
                            : "Etkin (Açılışta --minimized)"
                          : "Kapalı"}
                      </span>
                    </div>
                    {installStatus.install_path && (
                      <div className="font-mono text-[10px] text-slate-400 bg-slate-900 border border-slate-800 rounded-lg px-2.5 py-2 break-all">
                        {installStatus.install_path}
                      </div>
                    )}
                    {feedback && <div className="text-[11px] text-emerald-400">{feedback}</div>}
                  </div>
                  <div className="flex items-center justify-end gap-2 pt-3 border-t border-slate-800/80">
                    {installStatus.is_installed && (
                      <button
                        type="button"
                        onClick={async () => {
                          const msg = await onUninstall();
                          if (msg) setFeedback(msg);
                        }}
                        className="px-3 py-1.5 rounded-lg bg-red-900/60 hover:bg-red-700 text-red-100 text-[11px] font-medium cursor-pointer"
                      >
                        Sistemden Kaldır
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={onOpenInstall}
                      className="px-3.5 py-1.5 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-[11px] font-semibold cursor-pointer"
                    >
                      {installStatus.is_installed ? "Kurulumu Güncelle" : "Bu Cihaza Kur..."}
                    </button>
                  </div>
                </section>

                <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-4 flex flex-col justify-between gap-4">
                  <div className="space-y-3">
                    <h4 className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                      Sürüm ve Otomatik Güncelleme
                    </h4>
                    <div className="flex items-center justify-between gap-2">
                      <div>
                        <div className="text-slate-100 font-semibold">
                          MYL AI DESK{" "}
                          <span className="font-mono text-sky-300">
                            v{updateInfo?.current_version ?? "0.2.32"}
                          </span>
                        </div>
                        <div className="text-[11px] text-slate-500 mt-0.5">
                          {updFeedback ||
                            (updateInfo?.update_available
                              ? `Yeni sürüm hazır: v${updateInfo.latest_version}`
                              : "GitHub Releases üzerinden tek tıkla güncelleme.")}
                        </div>
                      </div>
                    </div>
                    <div className="flex flex-wrap items-center gap-2">
                      <button
                        type="button"
                        disabled={checkingUpd}
                        onClick={async () => {
                          setCheckingUpd(true);
                          setUpdFeedback(null);
                          try {
                            const info = await onCheckUpdate();
                            setUpdFeedback(
                              info.update_available
                                ? `Yeni sürüm bulundu: v${info.latest_version}`
                                : `Uygulama güncel (v${info.current_version}).`,
                            );
                          } catch (e) {
                            setUpdFeedback(`Kontrol edilemedi: ${String(e)}`);
                          } finally {
                            setCheckingUpd(false);
                          }
                        }}
                        className="px-3 py-1.5 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-200 text-[11px] font-medium cursor-pointer disabled:opacity-50"
                      >
                        {checkingUpd ? "Kontrol..." : "Güncellemeleri Kontrol Et"}
                      </button>
                      {updateInfo?.update_available && updateInfo.download_url && (
                        <button
                          type="button"
                          onClick={() => void onInstallUpdate(updateInfo)}
                          className="px-3 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-[11px] font-semibold cursor-pointer"
                        >
                          v{updateInfo.latest_version} Kur
                        </button>
                      )}
                    </div>
                  </div>
                  <label className="flex items-center justify-between gap-3 pt-3 border-t border-slate-800/80 cursor-pointer">
                    <div>
                      <span className="text-slate-200 font-medium">Otomatik Güncelleme</span>
                      <div className="text-[10.5px] text-slate-500 mt-0.5 leading-relaxed">
                        Yeni sürüm geldiğinde 20 sn geri sayımla otomatik güncellenir; uygulama simge
                        durumundayken veya saat yanındayken sistem bildirimi gönderilir.
                      </div>
                    </div>
                    <input
                      type="checkbox"
                      checked={settings.auto_update ?? false}
                      onChange={(e) => patch({ auto_update: e.target.checked })}
                      className="setting-check shrink-0"
                    />
                  </label>
                </section>
              </div>
            )}

            {/* TAB: KURUMSAL PORTAL */}
            {activeTab === "portal" && (
              <section className="bg-slate-950/80 border border-slate-800/90 rounded-xl p-4 space-y-3.5 text-xs">
                <div className="flex flex-wrap items-center justify-between gap-2 pb-3 border-b border-slate-800/80">
                  <div className="flex items-center gap-2.5">
                    <h4 className="text-[11px] font-semibold uppercase tracking-wider text-slate-400">
                      Captive Portal Otomatik Giriş (FortiGate)
                    </h4>
                    {cpStatus && (
                      <span
                        className={`px-2 py-0.5 rounded-full text-[10px] font-medium ${
                          cpStatus.state === "online" || cpStatus.state === "authenticated"
                            ? "bg-emerald-500/15 text-emerald-300"
                            : cpStatus.state === "disabled"
                              ? "bg-slate-700/60 text-slate-400"
                              : cpStatus.state === "paused_lockout" ||
                                  cpStatus.state === "auth_failed" ||
                                  cpStatus.state === "captcha_blocked"
                                ? "bg-red-500/15 text-red-300"
                                : "bg-amber-500/15 text-amber-300"
                        }`}
                      >
                        {cpStatus.state === "online"
                          ? "İnternet Açık"
                          : cpStatus.state === "authenticated"
                            ? "Otomatik Giriş OK"
                            : cpStatus.state === "disabled"
                              ? "Kapalı"
                              : cpStatus.state === "paused_lockout"
                                ? "Duraklatıldı"
                                : cpStatus.state === "captcha_blocked"
                                  ? "CAPTCHA"
                                  : cpStatus.state === "auth_failed"
                                    ? "Giriş Reddedildi"
                                    : "Kontrol Ediliyor"}
                      </span>
                    )}
                  </div>
                  <label className="flex items-center gap-2.5 cursor-pointer">
                    <span className="text-slate-200 font-medium">Etkin</span>
                    <input
                      type="checkbox"
                      checked={cpEnabled}
                      onChange={(e) => setCpEnabled(e.target.checked)}
                      className="setting-check"
                    />
                  </label>
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <label className="space-y-1">
                    <span className="text-slate-400">Kullanıcı Adı / T.C. Kimlik No</span>
                    <input
                      value={cpUsername}
                      onChange={(e) => setCpUsername(e.target.value)}
                      placeholder="Örn: 12345678901"
                      autoComplete="off"
                      className="w-full px-3 py-2 rounded-lg bg-slate-900 border border-slate-700/90 text-slate-100"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">Portal Şifresi</span>
                    <input
                      type="password"
                      value={cpPassword}
                      onChange={(e) => setCpPassword(e.target.value)}
                      placeholder={
                        cpHasPassword
                          ? "Kayıtlı şifre korunuyor (değiştirmek için yazın)"
                          : "Portal şifreniz"
                      }
                      autoComplete="new-password"
                      className="w-full px-3 py-2 rounded-lg bg-slate-900 border border-slate-700/90 text-slate-100"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">
                      Özel Portal Adresi (Boş = Otomatik Algıla)
                    </span>
                    <input
                      value={cpPortalUrl}
                      onChange={(e) => setCpPortalUrl(e.target.value)}
                      placeholder="http://10.10.18.254:1000/login?"
                      className="w-full px-3 py-2 rounded-lg bg-slate-900 border border-slate-700/90 text-slate-100 font-mono text-[11px]"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">Kontrol Aralığı (sn)</span>
                    <input
                      type="number"
                      min={20}
                      max={600}
                      value={cpInterval}
                      onChange={(e) => setCpInterval(Number(e.target.value))}
                      className="w-full px-3 py-2 rounded-lg bg-slate-900 border border-slate-700/90 text-slate-100 font-mono"
                    />
                  </label>
                </div>

                {cpStatus && (
                  <div className="rounded-lg bg-slate-900/90 border border-slate-800 px-3 py-2 space-y-1 text-[10.5px]">
                    <div className="text-slate-300">{cpStatus.message}</div>
                    <div className="flex flex-wrap gap-x-3 gap-y-0.5 text-slate-500 font-mono">
                      <span>Başarılı giriş: {cpStatus.auth_count}</span>
                      {cpStatus.last_auth_ms && (
                        <span>
                          Son giriş:{" "}
                          {new Date(cpStatus.last_auth_ms).toLocaleTimeString("tr-TR")}
                        </span>
                      )}
                      {cpStatus.keepalive_active && (
                        <span className="text-emerald-400">Keepalive aktif</span>
                      )}
                    </div>
                    {cpStatus.last_portal_url && (
                      <div className="text-[10px] text-slate-500 font-mono break-all">
                        Portal: {cpStatus.last_portal_url}
                      </div>
                    )}
                  </div>
                )}

                <div className="flex flex-wrap items-center justify-between gap-2 pt-2 border-t border-slate-800/80">
                  <span className="text-[10px] text-slate-500">
                    Bilgiler yalnızca bu cihazda AES-256-GCM şifreli kasada saklanır.
                  </span>
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      disabled={cpTesting || cpSaving}
                      onClick={() => void handleTestCaptive()}
                      className="px-3 py-1.5 rounded-lg bg-slate-800 hover:bg-slate-700 text-sky-300 text-[11px] font-medium cursor-pointer disabled:opacity-50"
                    >
                      {cpTesting ? "Test ediliyor..." : "Şimdi Test Et / Giriş Yap"}
                    </button>
                    <button
                      type="button"
                      disabled={cpSaving || cpTesting}
                      onClick={() => void handleSaveCaptive()}
                      className="px-3.5 py-1.5 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-[11px] font-semibold cursor-pointer disabled:opacity-50"
                    >
                      {cpSaving ? "Kaydediliyor..." : "Şifreli Kaydet"}
                    </button>
                  </div>
                </div>

                {cpFeedback && (
                  <div className="text-[11px] text-emerald-400">{cpFeedback}</div>
                )}
              </section>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};

/* Identity Mismatch Security Warning Modal */
export const IdentityMismatchModal: React.FC<{
  target: string;
  err: ConnectErrorPayload;
  onTrustAndRetry: () => void;
  onCancel: () => void;
}> = ({ target, err, onTrustAndRetry, onCancel }) => (
  <div className="fixed inset-0 z-50 bg-black/80 flex items-center justify-center p-4">
    <div className="w-full max-w-md bg-slate-900 border border-red-500/70 rounded-xl p-6 shadow-2xl space-y-4">
      <h2 className="text-base font-bold text-red-400">Güvenlik Uyarısı: Kimlik Değişti!</h2>
      <p className="text-xs text-slate-300 leading-relaxed">
        <strong className="font-mono text-sky-300">{target}</strong> hedefi daha önce farklı bir
        kriptografik anahtarla doğrulanmıştı. Karşı cihaz yeniden kurulmuş olabilir ya da bir saldırı
        söz konusu olabilir.
      </p>
      <div className="bg-slate-950 border border-slate-800 rounded-lg p-3 text-xs font-mono space-y-1">
        <div className="text-slate-400">
          Eski İz: <span className="text-red-400">{err.old_fingerprint}</span>
        </div>
        <div className="text-slate-400">
          Yeni İz: <span className="text-amber-300">{err.new_fingerprint}</span>
        </div>
      </div>
      <div className="flex justify-end gap-2">
        <button onClick={onCancel} className="px-4 py-2 rounded bg-slate-800 text-slate-200 text-xs cursor-pointer">
          İptal Et (Güvenli)
        </button>
        <button onClick={onTrustAndRetry} className="px-4 py-2 rounded bg-red-700 hover:bg-red-600 text-white text-xs font-semibold cursor-pointer">
          Yeni Kimliğe Güven
        </button>
      </div>
    </div>
  </div>
);

/* Self-Installer Modal */
export const InstallModal: React.FC<{
  installStatus: InstallStatus;
  onInstalled: (msg: string) => void;
  onClose: () => void;
}> = ({ installStatus, onInstalled, onClose }) => {
  const [autostart, setAutostart] = useState(true);
  const [installService, setInstallService] = useState(true);
  const [desktopShortcut, setDesktopShortcut] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const targetPreview = installService
    ? "C:\\Program Files\\MYL AI DESK\\MYL-AI-DESK.exe"
    : "%LOCALAPPDATA%\\Programs\\MYL AI DESK\\MYL-AI-DESK.exe";

  const handleInstall = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    const opts: InstallOptions = {
      autostart,
      desktop_shortcut: desktopShortcut,
      install_service: installService,
      relaunch: true,
    };
    try {
      const res = await api.installApp(opts);
      onInstalled(res.message);
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
      <form
        onSubmit={handleInstall}
        className="w-full max-w-md bg-slate-900 border border-sky-500/40 rounded-2xl p-6 shadow-2xl space-y-4"
      >
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="w-10 h-10 rounded-xl bg-sky-500/15 border border-sky-400/30 flex items-center justify-center text-sky-300">
              <IconShield className="w-5 h-5" />
            </div>
            <div>
              <h2 className="text-base font-semibold text-slate-100">
                {installStatus.is_installed
                  ? "MYL AI DESK Kurulumunu Güncelle"
                  : "MYL AI DESK'i Bu Cihaza Kur"}
              </h2>
              <p className="text-xs text-slate-400">
                AnyDesk tarzı hızlı kurulum — birkaç saniyede tamamlanır.
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="text-slate-400 hover:text-slate-100 cursor-pointer"
          >
            <IconX />
          </button>
        </div>

        <div className="bg-slate-950 border border-slate-800 rounded-xl p-3 space-y-1">
          <div className="text-[10px] uppercase tracking-wider text-slate-500">
            Kurulum Dizini
          </div>
          <div className="font-mono text-[11px] text-sky-300 break-all">
            {targetPreview}
          </div>
        </div>

        <div className="space-y-2.5 text-xs text-slate-200">
          <label className="surface-subtle flex items-start justify-between gap-3 cursor-pointer p-2.5 rounded-xl">
            <div>
              <div className="font-medium">Bilgisayar açılınca otomatik başlat</div>
              <div className="text-[11px] text-slate-400">
                Her yeniden başlatmada arka planda küçültülmüş olarak açılır ve bağlantı bekler.
              </div>
            </div>
            <input
              type="checkbox"
              checked={autostart}
              onChange={(e) => setAutostart(e.target.checked)}
              className="setting-check mt-0.5"
            />
          </label>

          <label className="surface-subtle flex items-start justify-between gap-3 cursor-pointer p-2.5 rounded-xl">
            <div>
              <div className="font-medium">Yönetici servisi / yüksek öncelikli görevle kur</div>
              <div className="text-[11px] text-slate-400">
                Windows UAC izni ister. Admin yetkiniz yoksa kapatıp kullanıcı dizinine kurabilirsiniz.
              </div>
            </div>
            <input
              type="checkbox"
              checked={installService}
              onChange={(e) => setInstallService(e.target.checked)}
              className="setting-check mt-0.5"
            />
          </label>

          <label className="surface-subtle flex items-center justify-between gap-3 cursor-pointer p-2.5 rounded-xl">
            <span className="font-medium">Masaüstü kısayolu oluştur</span>
            <input
              type="checkbox"
              checked={desktopShortcut}
              onChange={(e) => setDesktopShortcut(e.target.checked)}
              className="setting-check"
            />
          </label>
        </div>

        {error && (
          <div className="rounded-lg px-3 py-2 bg-red-950/60 border border-red-600/40 text-xs text-red-200 leading-relaxed">
            {error}
          </div>
        )}

        <div className="flex items-center justify-end gap-2 pt-1">
          <button
            type="button"
            onClick={onClose}
            disabled={busy}
            className="px-4 py-2 rounded-lg text-xs text-slate-300 hover:bg-slate-800 cursor-pointer disabled:opacity-50"
          >
            Vazgeç
          </button>
          <button
            type="submit"
            disabled={busy}
            className="px-4 py-2 rounded-lg bg-sky-500 hover:bg-sky-400 text-slate-950 text-xs font-bold cursor-pointer disabled:opacity-50"
          >
            {busy ? "Kuruluyor..." : "Kur ve Kurulu Dizinle Başlat"}
          </button>
        </div>
      </form>
    </div>
  );
};

/* Live Network & Firewall Diagnostics Modal */
export const DiagnosticsModal: React.FC<{
  onClose: () => void;
}> = ({ onClose }) => {
  const [report, setReport] = useState<NetworkDiagnosticsReport | null>(null);
  const [busy, setBusy] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  const [copied, setCopied] = useState<"ticket" | "report" | null>(null);

  const runCheck = async () => {
    setBusy(true);
    setErr(null);
    try {
      const r = await api.diagnoseNetwork();
      setReport(r);
    } catch (e) {
      setErr(String(e));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    void runCheck();
  }, []);

  const copyTicket = async () => {
    if (!report) return;
    await navigator.clipboard.writeText(report.direct_ticket);
    setCopied("ticket");
    setTimeout(() => setCopied(null), 1800);
  };

  const copyReport = async () => {
    if (!report) return;
    const lines = [
      `MYL AI DESK Ağ Tanılama Raporu`,
      `Özet: ${report.summary_tr}`,
      `iroh Relay: ${report.iroh_online ? report.relay_url : "BAĞLI DEĞİL"}`,
      `Sistem Proxy: ${report.proxy_detected ?? "Yok"}`,
      `Genel İnternet: ${report.internet_ok ? "AÇIK" : "ENGEL/HATA"}`,
      `MYL Sunucusu (HTTPS-443): ${report.server_ok ? "AÇIK" : "ENGEL/HATA"}`,
      `Dizin Relayleri: ${report.any_relay_ok ? "AÇIK" : "ENGEL/HATA"}`,
      ...report.checks.map(
        (c) =>
          `- ${c.name}: ${c.ok ? `OK HTTP ${c.status ?? ""} (${c.latency_ms} ms)` : `HATA ${c.error ?? ""}`}`,
      ),
    ];
    await navigator.clipboard.writeText(lines.join("\n"));
    setCopied("report");
    setTimeout(() => setCopied(null), 1800);
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
      <div className="w-full max-w-lg max-h-[88vh] overflow-y-auto bg-slate-900 border border-slate-700 rounded-2xl p-6 shadow-2xl space-y-4">
        <div className="flex items-start justify-between gap-3">
          <div>
            <h2 className="text-base font-semibold text-slate-100">Ağ ve Güvenlik Duvarı Tanılama</h2>
            <p className="text-xs text-slate-400">
              Kurumsal güvenlik duvarı, Windows Schannel TLS, proxy, TCP:443 ve sunucu erişimini canlı test eder.
            </p>
          </div>
          <button onClick={onClose} className="text-slate-400 hover:text-slate-100 cursor-pointer">
            <IconX />
          </button>
        </div>

        {busy && (
          <div className="rounded-xl bg-slate-950 border border-slate-800 p-4 text-xs text-sky-300 text-center">
            Canlı internet, relay ve proxy test ediliyor...
          </div>
        )}

        {err && (
          <div className="rounded-xl bg-red-950/60 border border-red-600/40 p-3 text-xs text-red-200">
            {err}
          </div>
        )}

        {!busy && report && (
          <>
            <div
              className={`rounded-xl p-3 text-xs leading-relaxed border ${
                report.server_ok || (report.iroh_online && report.any_relay_ok)
                  ? "bg-emerald-950/50 border-emerald-600/40 text-emerald-200"
                  : "bg-amber-950/55 border-amber-600/45 text-amber-200"
              }`}
            >
              {report.summary_tr}
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 text-xs">
              <div className="bg-slate-950 border border-slate-800 rounded-lg p-2.5">
                <div className="text-[10px] uppercase text-slate-500">iroh Relay</div>
                <div
                  className={`font-mono text-[11px] truncate mt-0.5 ${
                    report.iroh_online ? "text-emerald-300" : "text-red-400"
                  }`}
                  title={report.relay_url ?? ""}
                >
                  {report.iroh_online ? report.relay_url : "Bağlı değil"}
                </div>
              </div>
              <div className="bg-slate-950 border border-slate-800 rounded-lg p-2.5">
                <div className="text-[10px] uppercase text-slate-500">Windows Sistem Proxy</div>
                <div className="font-mono text-[11px] text-slate-200 truncate mt-0.5">
                  {report.proxy_detected ?? "Algılanmadı (Direkt)"}
                </div>
              </div>
            </div>

            <div className="bg-slate-950 border border-slate-800 rounded-xl divide-y divide-white/[0.06] text-xs">
              {report.checks.map((c) => (
                <div key={c.name} className="px-3 py-2 space-y-1">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-slate-200 truncate">{c.name}</span>
                    {c.ok ? (
                      <span className="font-mono text-[11px] text-emerald-400 shrink-0">
                        ✓ {c.name.startsWith("Ham TCP") ? `Port ${c.status}` : `HTTP ${c.status}`} · {c.latency_ms} ms
                      </span>
                    ) : (
                      <span className="font-mono text-[10.5px] text-red-400 shrink-0">
                        ✕ Hata · {c.latency_ms} ms
                      </span>
                    )}
                  </div>
                  {!c.ok && (
                    <div className="text-[10.5px] font-mono text-red-400 break-words selectable leading-relaxed">
                      {c.error ?? "Hata"}
                    </div>
                  )}
                </div>
              ))}
            </div>

            <div className="bg-slate-950 border border-sky-500/30 rounded-xl p-3 space-y-1.5">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[10.5px] font-semibold uppercase tracking-wider text-sky-300">
                  Direkt Bağlantı Bileti (Dizinsiz Yedek)
                </span>
                <button
                  type="button"
                  onClick={copyTicket}
                  className="px-2.5 py-1 rounded bg-sky-500/15 hover:bg-sky-500/25 text-sky-300 text-[11px] font-medium flex items-center gap-1 cursor-pointer"
                >
                  <IconCopy className="w-3 h-3" />
                  {copied === "ticket" ? "Kopyalandı!" : "Kopyala"}
                </button>
              </div>
              <div className="font-mono text-[10px] text-slate-300 break-all selectable">
                {report.direct_ticket}
              </div>
              <p className="text-[10.5px] text-slate-500">
                Dizin sunucuları engelliyse bu bileti kopyalayıp karşı bilgisayardaki bağlantı kutusuna yapıştırabilirsiniz.
              </p>
            </div>
          </>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={runCheck}
              disabled={busy}
              className="px-3.5 py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-xs font-semibold cursor-pointer disabled:opacity-50"
            >
              Tekrar Test Et
            </button>
            <button
              type="button"
              onClick={copyReport}
              disabled={!report || busy}
              className="px-3.5 py-2 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-200 text-xs font-medium cursor-pointer disabled:opacity-50"
            >
              {copied === "report" ? "Rapor Kopyalandı!" : "Raporu Kopyala"}
            </button>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="px-4 py-2 rounded-lg text-xs text-slate-300 hover:bg-slate-800 cursor-pointer"
          >
            Kapat
          </button>
        </div>
      </div>
    </div>
  );
};

/* Admin -> User Live Message Popup Modal */
export const AdminMessageModal: React.FC<{
  messages: AdminMessage[];
  onReply: (body: string) => Promise<void>;
  onClose: () => void;
}> = ({ messages, onReply, onClose }) => {
  const [replyText, setReplyText] = useState("");
  const [sending, setSending] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const endRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    endRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length]);

  const send = async (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = replyText.trim();
    if (!trimmed || sending) return;
    setSending(true);
    setErr(null);
    try {
      await onReply(trimmed);
      setReplyText("");
    } catch (error) {
      setErr(String(error));
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
      <div className="w-full max-w-md bg-slate-900 border border-sky-500/50 rounded-2xl shadow-2xl flex flex-col max-h-[82vh] overflow-hidden">
        <div className="px-5 py-3.5 border-b border-slate-800 flex items-center justify-between gap-3 shrink-0 bg-slate-950/60">
          <div className="flex items-center gap-2.5 min-w-0">
            <div className="w-8 h-8 rounded-full bg-sky-500/20 border border-sky-400/40 flex items-center justify-center text-sky-300 text-xs font-bold shrink-0">
              A
            </div>
            <div className="min-w-0">
              <div className="flex items-center gap-2">
                <h2 className="text-sm font-semibold text-slate-100 truncate">
                  Yöneticiden Mesaj
                </h2>
                <span className="inline-flex items-center gap-1 px-1.5 py-0.5 rounded-full bg-emerald-500/15 text-emerald-300 text-[10px] font-medium">
                  <span className="w-1.5 h-1.5 rounded-full bg-emerald-400" />
                  Canlı
                </span>
              </div>
              <p className="text-[11px] text-slate-400">
                MYL AI DESK Destek &amp; Yönetim
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="chrome-btn p-1 rounded-lg text-slate-400 hover:text-slate-100 cursor-pointer"
          >
            <IconX />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-4 space-y-2.5 bg-slate-950/40 min-h-[180px]">
          {messages.map((m) => {
            const isAdmin = m.sender === "admin";
            const time = new Date(m.created_at_ms).toLocaleTimeString("tr-TR", {
              hour: "2-digit",
              minute: "2-digit",
            });
            return (
              <div
                key={m.id}
                className={`flex flex-col ${isAdmin ? "items-start" : "items-end"}`}
              >
                <div
                  className={`max-w-[85%] rounded-2xl px-3.5 py-2.5 text-xs leading-relaxed break-words selectable border ${
                    isAdmin
                      ? "bg-sky-950/80 border-sky-500/35 text-slate-100 rounded-tl-sm"
                      : "bg-emerald-950/80 border-emerald-500/35 text-emerald-100 rounded-tr-sm"
                  }`}
                >
                  <div className="flex items-center justify-between gap-3 text-[10px] mb-1 opacity-80">
                    <span className="font-semibold">
                      {isAdmin ? m.sender_name || "Yönetici" : "Siz"}
                    </span>
                    <span className="font-mono">{time}</span>
                  </div>
                  <div className="whitespace-pre-wrap">{m.body}</div>
                </div>
              </div>
            );
          })}
          <div ref={endRef} />
        </div>

        <form onSubmit={send} className="p-3.5 border-t border-slate-800 bg-slate-900 space-y-2 shrink-0">
          {err && <div className="text-[11px] text-red-400 break-words">{err}</div>}
          <div className="flex items-center gap-2">
            <input
              value={replyText}
              onChange={(e) => setReplyText(e.target.value)}
              placeholder="Yöneticiye cevap yazın..."
              autoFocus
              disabled={sending}
              className="flex-1 px-3 py-2 rounded-lg bg-slate-950 border border-slate-700 text-xs text-slate-100 focus:outline-none focus:border-sky-400 disabled:opacity-50"
            />
            <button
              type="submit"
              disabled={sending || !replyText.trim()}
              className="px-3.5 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white text-xs font-semibold cursor-pointer disabled:opacity-50 shrink-0"
            >
              {sending ? "..." : "Cevap Ver"}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};

/* Unattended Access Password Prompt Modal */
export const PasswordPromptModal: React.FC<{
  target: string;
  label: string;
  errorMessage: string | null;
  initialRemember: boolean;
  onSubmit: (password: string, remember: boolean) => void;
  onRequestManualConsent: () => void;
  onCancel: () => void;
}> = ({
  target,
  label,
  errorMessage,
  initialRemember,
  onSubmit,
  onRequestManualConsent,
  onCancel,
}) => {
  const [password, setPassword] = useState("");
  const [remember, setRemember] = useState(initialRemember);
  const [showPw, setShowPw] = useState(false);

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!password) return;
    onSubmit(password, remember);
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
      <form
        onSubmit={handleSubmit}
        className="w-full max-w-md bg-slate-900 border border-sky-500/45 rounded-2xl p-6 shadow-2xl space-y-4"
      >
        <div className="flex items-start justify-between gap-3">
          <div className="flex items-center gap-3 min-w-0">
            <div className="w-10 h-10 rounded-full bg-sky-500/15 border border-sky-400/35 flex items-center justify-center text-sky-300 shrink-0">
              <IconShield className="w-5 h-5" />
            </div>
            <div className="min-w-0">
              <h2 className="text-base font-semibold text-slate-100">
                Şifreli Bağlantı Gerekli
              </h2>
              <p className="text-xs text-slate-400 truncate">
                <span className="font-mono text-sky-300">{label || target}</span> gözetimsiz şifre ile korunuyor
              </p>
            </div>
          </div>
          <button
            type="button"
            onClick={onCancel}
            className="text-slate-400 hover:text-white cursor-pointer"
          >
            <IconX />
          </button>
        </div>

        <div className="bg-slate-950 border border-slate-800 rounded-lg px-3 py-2 flex items-center justify-between text-xs">
          <span className="text-slate-500">Hedef Cihaz</span>
          <span className="font-mono text-slate-200 truncate">{target}</span>
        </div>

        {errorMessage && (
          <div className="rounded-lg bg-red-950/60 border border-red-500/40 px-3 py-2 text-xs text-red-200">
            {errorMessage}
          </div>
        )}

        <div className="space-y-1.5">
          <label className="text-xs text-slate-300">Bağlantı Şifresi</label>
          <div className="flex items-center gap-2">
            <input
              type={showPw ? "text" : "password"}
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              placeholder="Karşı bilgisayarda belirlediğiniz şifre..."
              autoFocus
              required
              className="flex-1 px-3 py-2.5 rounded-lg bg-slate-950 border border-slate-700 text-sm text-slate-100 focus:outline-none focus:border-sky-400"
            />
            <button
              type="button"
              onClick={() => setShowPw((v) => !v)}
              className="px-2.5 py-2.5 rounded-lg bg-slate-800 hover:bg-slate-700 text-[11px] text-slate-300 cursor-pointer shrink-0"
            >
              {showPw ? "Gizle" : "Göster"}
            </button>
          </div>
        </div>

        <label className="flex items-center justify-between gap-3 text-xs text-slate-300 cursor-pointer">
          <span>Bu bilgisayarın şifresini kasada hatırla</span>
          <input
            type="checkbox"
            checked={remember}
            onChange={(e) => setRemember(e.target.checked)}
            className="setting-check"
          />
        </label>

        <div className="flex flex-col sm:flex-row gap-2 pt-1">
          <button
            type="submit"
            disabled={!password}
            className="flex-1 py-2.5 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-xs font-semibold cursor-pointer disabled:opacity-50"
          >
            Şifre ile Bağlan
          </button>
          <button
            type="button"
            onClick={onRequestManualConsent}
            className="px-3.5 py-2.5 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-200 text-xs font-medium cursor-pointer"
          >
            Şifresiz Onay İste
          </button>
          <button
            type="button"
            onClick={onCancel}
            className="px-3.5 py-2.5 rounded-lg text-slate-400 hover:text-slate-100 hover:bg-slate-800 text-xs cursor-pointer"
          >
            İptal
          </button>
        </div>
      </form>
    </div>
  );
};
