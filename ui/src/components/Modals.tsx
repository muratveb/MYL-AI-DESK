import React, { useState } from "react";
import type {
  AppSettings,
  ConnectErrorPayload,
  Folder,
  IdentityView,
  IncomingRequestPayload,
  LookMode,
  QualityPreset,
  SavedDevice,
  ThemeMode,
  TrustedPeer,
} from "../types";
import { dict } from "../i18n";
import { IconLogo, IconShield, IconTrash, IconX } from "./Icons";

/* First-run / edit Alias Modal */
export const AliasModal: React.FC<{
  identity: IdentityView;
  isFirstRun: boolean;
  onSave: (alias: string) => Promise<string | null>;
  onSkip: () => void;
}> = ({ identity, isFirstRun, onSave, onSkip }) => {
  const [name, setName] = useState(
    identity.alias ? identity.alias.split("@")[0] : "",
  );
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    const err = await onSave(name);
    setBusy(false);
    if (err) setError(err);
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/70 flex items-center justify-center p-4">
      <form
        onSubmit={submit}
        className="w-full max-w-md bg-slate-900 border border-slate-700 rounded-xl p-6 shadow-2xl space-y-4"
      >
        <div className="flex items-center gap-3">
          <IconLogo className="w-10 h-9" />
          <div>
            <h2 className="text-base font-semibold text-slate-100">
              {isFirstRun ? "MYL AI DESK'e Hoş Geldiniz" : "Takma Adınızı Düzenleyin"}
            </h2>
            <p className="text-xs text-slate-400">
              16 haneli numaranız hazır. İsterseniz kolay bir isim de seçin.
            </p>
          </div>
        </div>

        <div className="bg-slate-950 border border-slate-800 rounded-lg p-3 text-center">
          <div className="text-[10px] uppercase tracking-wider text-slate-500">
            Benzersiz Bağlantı Numaranız
          </div>
          <div className="font-mono text-lg font-bold tracking-widest text-sky-300 mt-0.5 selectable">
            {identity.device_id_formatted}
          </div>
        </div>

        <div>
          <label className="block text-xs font-medium text-slate-300 mb-1.5">
            Kolay Bağlantı İsmi (İsteğe Bağlı)
          </label>
          <div className="flex items-center bg-slate-950 border border-slate-700 rounded-lg overflow-hidden focus-within:border-sky-400">
            <input
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="murat"
              autoFocus
              className="flex-1 px-3 py-2 bg-transparent text-sm text-slate-100 focus:outline-none"
            />
            <span className="px-3 py-2 bg-slate-800/80 text-xs font-mono text-sky-300 border-l border-slate-700">
              @myldesk
            </span>
          </div>
          <p className="text-[11px] text-slate-500 mt-1">
            3–32 karakter (a-z, 0-9, nokta, tire, alt tire). Hem numaranız hem bu isim aynı anda çalışır.
          </p>
          {error && <p className="text-xs text-red-400 mt-1.5">{error}</p>}
        </div>

        <div className="flex items-center justify-end gap-2 pt-2">
          <button
            type="button"
            onClick={onSkip}
            className="px-4 py-2 rounded-lg text-xs text-slate-300 hover:bg-slate-800 cursor-pointer"
          >
            {isFirstRun ? "Şimdi değil" : "İptal"}
          </button>
          <button
            type="submit"
            disabled={busy}
            className="px-4 py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-xs font-semibold cursor-pointer disabled:opacity-50"
          >
            {busy ? "Kaydediliyor..." : "Kaydet ve Yayınla"}
          </button>
        </div>
      </form>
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
  folders: Folder[];
  initial: SavedDevice | null;
  onSave: (dev: SavedDevice) => Promise<void>;
  onClose: () => void;
}> = ({ folders, initial, onSave, onClose }) => {
  const [name, setName] = useState(initial?.name ?? "");
  const [target, setTarget] = useState(initial?.target ?? "");
  const [folderId, setFolderId] = useState<string>(initial?.folder_id ?? folders[0]?.id ?? "");
  const [tags, setTags] = useState(initial?.tags.join(", ") ?? "");
  const [savedPassword, setSavedPassword] = useState(initial?.saved_password ?? "");
  const [notes, setNotes] = useState(initial?.notes ?? "");

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!name.trim() || !target.trim()) return;
    await onSave({
      id: initial?.id ?? crypto.randomUUID(),
      folder_id: folderId || null,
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
          placeholder="Cihaz adı (ör. İş Yeri Bilgisayarı)"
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
        <select
          value={folderId}
          onChange={(e) => setFolderId(e.target.value)}
          className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-slate-700 text-xs text-slate-100 focus:outline-none focus:border-sky-400"
        >
          <option value="">Klasör yok</option>
          {folders.map((f) => (
            <option key={f.id} value={f.id}>
              {f.name}
            </option>
          ))}
        </select>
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
  settings: AppSettings;
  hasMasterPassword: boolean;
  trustedPeers: Record<string, TrustedPeer>;
  onUpdateSettings: (s: AppSettings) => Promise<void>;
  onSetUnattended: (password: string, enabled: boolean) => Promise<string | null>;
  onSetMasterPassword: (pw: string) => Promise<string | null>;
  onRemoveTrusted: (key: string) => Promise<void>;
  onClose: () => void;
}> = ({
  settings,
  hasMasterPassword,
  trustedPeers,
  onUpdateSettings,
  onSetUnattended,
  onSetMasterPassword,
  onRemoveTrusted,
  onClose,
}) => {
  const [unattPw, setUnattPw] = useState("");
  const [unattEnabled, setUnattEnabled] = useState(settings.allow_unattended);
  const [masterPw, setMasterPw] = useState("");
  const [feedback, setFeedback] = useState<string | null>(null);

  const patch = (partial: Partial<AppSettings>) =>
    void onUpdateSettings({ ...settings, ...partial });

  return (
    <div className="fixed inset-0 z-50 bg-black/70 flex items-center justify-center p-4">
      <div className="w-full max-w-xl max-h-[85vh] overflow-y-auto bg-slate-900 border border-slate-700 rounded-xl p-6 shadow-2xl space-y-5">
        <div className="flex items-center justify-between">
          <h2 className="text-base font-semibold text-slate-100">Ayarlar</h2>
          <button onClick={onClose} className="text-slate-400 hover:text-slate-100 cursor-pointer">
            <IconX />
          </button>
        </div>

        {/* Appearance */}
        <section className="space-y-3 border-b border-slate-800 pb-4">
          <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400">
            Görünüm ve Dil
          </h3>
          <div className="grid grid-cols-3 gap-3 text-xs">
            <label className="space-y-1">
              <span className="text-slate-400">Tema</span>
              <select
                value={settings.theme}
                onChange={(e) => patch({ theme: e.target.value as ThemeMode })}
                className="w-full bg-slate-950 border border-slate-700 rounded px-2 py-1.5 text-slate-100"
              >
                <option value="dark">Koyu</option>
                <option value="light">Açık</option>
              </select>
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">Stil</span>
              <select
                value={settings.look}
                onChange={(e) => patch({ look: e.target.value as LookMode })}
                className="w-full bg-slate-950 border border-slate-700 rounded px-2 py-1.5 text-slate-100"
              >
                <option value="neon">Neon (Önerilen)</option>
                <option value="classic">Klasik</option>
                <option value="cabin">Kabin</option>
              </select>
            </label>
            <label className="space-y-1">
              <span className="text-slate-400">Dil</span>
              <select
                value={settings.language}
                onChange={(e) => patch({ language: e.target.value })}
                className="w-full bg-slate-950 border border-slate-700 rounded px-2 py-1.5 text-slate-100"
              >
                <option value="tr">Türkçe</option>
                <option value="en">English</option>
              </select>
            </label>
          </div>
          <label className="block text-xs space-y-1">
            <span className="text-slate-400">Varsayılan Görüntü Kalitesi</span>
            <select
              value={settings.default_quality}
              onChange={(e) => patch({ default_quality: e.target.value as QualityPreset })}
              className="w-full bg-slate-950 border border-slate-700 rounded px-2 py-1.5 text-slate-100"
            >
              <option value="auto">Otomatik</option>
              <option value="high">Yüksek</option>
              <option value="balanced">Dengeli</option>
              <option value="low_bandwidth">Düşük Bant</option>
            </select>
          </label>
        </section>

        {/* Security & Unattended Access */}
        <section className="space-y-3 border-b border-slate-800 pb-4 text-xs">
          <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400">
            Güvenlik ve Erişim İzni
          </h3>
          <label className="flex items-center justify-between gap-3 cursor-pointer">
            <span className="text-slate-200">Her gelen bağlantıda onay iste</span>
            <input
              type="checkbox"
              checked={settings.require_consent}
              onChange={(e) => patch({ require_consent: e.target.checked })}
              className="setting-check"
            />
          </label>
          <div className="bg-slate-950 border border-slate-800 rounded-lg p-3 space-y-2.5">
            <label className="flex items-center justify-between gap-3 cursor-pointer">
              <span className="text-slate-200 font-medium">Gözetimsiz Erişim (Şifre ile)</span>
              <input
                type="checkbox"
                checked={unattEnabled}
                onChange={(e) => setUnattEnabled(e.target.checked)}
                className="setting-check"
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
                className="flex-1 px-2.5 py-1.5 rounded bg-slate-900 border border-slate-700 text-slate-100"
              />
              <button
                onClick={async () => {
                  const err = await onSetUnattended(unattPw, unattEnabled);
                  setFeedback(err ?? "Gözetimsiz erişim güncellendi.");
                  if (!err) setUnattPw("");
                }}
                className="px-3 py-1.5 rounded bg-sky-600 hover:bg-sky-500 text-white font-medium cursor-pointer"
              >
                Kaydet
              </button>
            </div>
          </div>

          {/* Vault Master Password */}
          <div className="bg-slate-950 border border-slate-800 rounded-lg p-3 space-y-2">
            <div className="text-slate-200 font-medium">
              Yerel Kasa Ana Şifresi ({hasMasterPassword ? "Etkin" : "Cihaz Anahtarı"})
            </div>
            <div className="flex gap-2">
              <input
                type="password"
                value={masterPw}
                onChange={(e) => setMasterPw(e.target.value)}
                placeholder="Boş bırakırsan şifre kalkar"
                className="flex-1 px-2.5 py-1.5 rounded bg-slate-900 border border-slate-700 text-slate-100"
              />
              <button
                onClick={async () => {
                  const err = await onSetMasterPassword(masterPw);
                  setFeedback(err ?? "Kasa şifresi güncellendi.");
                  if (!err) setMasterPw("");
                }}
                className="px-3 py-1.5 rounded bg-slate-700 hover:bg-slate-600 text-white font-medium cursor-pointer"
              >
                Uygula
              </button>
            </div>
          </div>

          {feedback && <div className="text-xs text-emerald-400">{feedback}</div>}
        </section>

        {/* TOFU Trusted Peers */}
        <section className="space-y-2 text-xs">
          <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400">
            Güvenilen Cihaz Parmak İzleri (TOFU)
          </h3>
          {Object.keys(trustedPeers).length === 0 ? (
            <div className="text-slate-500">Henüz sabitlenmiş cihaz kimliği yok.</div>
          ) : (
            <div className="space-y-1.5">
              {Object.entries(trustedPeers).map(([key, tp]) => (
                <div
                  key={key}
                  className="flex items-center justify-between gap-2 px-3 py-2 rounded bg-slate-950 border border-slate-800"
                >
                  <div className="min-w-0">
                    <div className="text-slate-200 font-mono truncate">{tp.target_key}</div>
                    <div className="text-[10px] text-emerald-400 font-mono">
                      İz: {tp.fingerprint} · ID: {tp.device_id}
                    </div>
                  </div>
                  <button
                    onClick={() => void onRemoveTrusted(key)}
                    className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-red-400 cursor-pointer"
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

/* Vault Unlock Screen */
export const VaultUnlockModal: React.FC<{
  onUnlock: (pw: string) => Promise<string | null>;
}> = ({ onUnlock }) => {
  const [pw, setPw] = useState("");
  const [err, setErr] = useState<string | null>(null);
  return (
    <div className="fixed inset-0 z-50 bg-slate-950/95 flex items-center justify-center p-4">
      <form
        onSubmit={async (e) => {
          e.preventDefault();
          const res = await onUnlock(pw);
          if (res) setErr(res);
        }}
        className="w-full max-w-sm bg-slate-900 border border-slate-700 rounded-xl p-6 space-y-4 shadow-2xl"
      >
        <div className="text-center space-y-1">
          <IconLogo className="w-12 h-10 mx-auto" />
          <h2 className="text-sm font-semibold text-slate-100">MYL AI DESK Kasası Kilitli</h2>
          <p className="text-xs text-slate-400">Devam etmek için ana şifrenizi girin.</p>
        </div>
        <input
          type="password"
          value={pw}
          onChange={(e) => setPw(e.target.value)}
          placeholder="Ana Şifre"
          autoFocus
          className="w-full px-3 py-2 rounded-lg bg-slate-950 border border-slate-700 text-sm text-slate-100 focus:outline-none focus:border-sky-400"
        />
        {err && <div className="text-xs text-red-400">{err}</div>}
        <button type="submit" className="w-full py-2 rounded-lg bg-sky-600 hover:bg-sky-500 text-white text-xs font-semibold cursor-pointer">
          Kasayı Aç
        </button>
      </form>
    </div>
  );
};
